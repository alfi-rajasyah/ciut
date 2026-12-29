//! Starts `ffmpeg` and `ffprobe` in a safe way, and reads their progress and errors.

use std::{
    collections::HashSet,
    ffi::OsString,
    io,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::TempDir;

use crate::{
    Context, Error, OutputFile, Result, Tool,
    process::{self, Exit},
};

/// The container formats that Ciut opens. FFmpeg also knows playlists, which can make it read
/// other files or connect to the internet, so a file must not decide the format alone.
const INPUT_FORMATS: &str = "mov,matroska,webm,mp3,aac,ogg,wav,flac";

/// Parts of a video that may be missing before a result counts as incomplete.
const LENGTH_TOLERANCE: f64 = 0.05;

#[derive(Clone, Copy)]
pub(super) enum Program {
    Ffmpeg,
    Ffprobe,
}

impl Program {
    fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
        }
    }

    pub(super) fn command(self) -> Command {
        let mut command = Command::new(self.name());
        command.arg("-hide_banner");
        command
    }
}

/// Runs a program until it ends.
pub(super) fn start(cx: &Context<'_>, command: Command, on_line: impl FnMut(&str)) -> Result<Exit> {
    process::run(command, cx.cancel_token(), on_line).map_err(|error| match error {
        Error::Io(error) if error.kind() == io::ErrorKind::NotFound => {
            Error::EngineMissing(Tool::Ffmpeg)
        }
        error => error,
    })
}

/// Adds an input file, with limits on what FFmpeg may open because of it.
pub(super) fn add_input(command: &mut Command, path: &Path) {
    command.args(["-protocol_whitelist", "file"]);
    command.args(["-format_whitelist", INPUT_FORMATS, "-i"]);
    command.arg(file_url(path));
}

/// Without the prefix, FFmpeg reads a name such as `http:a.mp4` as an address.
pub(super) fn file_url(path: &Path) -> OsString {
    let mut url = OsString::from("file:");
    url.push(path);
    url
}

/// The first error line, without the address of the part of FFmpeg that wrote it.
pub(super) fn reason(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("FFmpeg gave no reason");
    let line = match line.split_once("] ") {
        Some((source, rest)) if source.starts_with('[') => rest,
        _ => line,
    };
    line.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// Reads the whole file to find its duration in seconds.
pub(super) fn measure(cx: &Context<'_>, input: &Path) -> Result<f64> {
    let mut command = Program::Ffmpeg.command();
    command.args(["-nostdin", "-v", "error", "-nostats"]);
    command.args(["-progress", "pipe:1"]);
    add_input(&mut command, input);
    command.args(["-map", "0:V:0?", "-map", "0:a?", "-c", "copy"]);
    command.args(["-f", "null", "-"]);
    let mut seconds = 0.0;
    let exit = start(cx, command, |line| {
        seconds = out_time(line).unwrap_or(seconds);
    })?;
    if exit.status.success() {
        Ok(seconds)
    } else {
        Err(Error::InvalidInput(reason(&exit.stderr)))
    }
}

/// The position in seconds from a line of `-progress`.
fn out_time(line: &str) -> Option<f64> {
    let microseconds: f64 = line.strip_prefix("out_time_us=")?.trim().parse().ok()?;
    Some(microseconds / 1e6)
}

/// Reads the version from the banner. It uses a library, because a development build of FFmpeg has
/// no version number of its own.
fn is_before_5_1(banner: &str) -> bool {
    let version = banner.lines().find_map(|line| {
        let (built, _) = line.trim().strip_prefix("libavcodec ")?.split_once('/')?;
        let mut numbers = built.split('.').map(|number| number.trim().parse().ok());
        Some((numbers.next()??, numbers.next()??))
    });
    version.is_some_and(|version: (u32, u32)| version < (59, 37))
}

/// The FFmpeg of the user, for one job.
pub(super) struct Ffmpeg<'a> {
    cx: &'a Context<'a>,
    input: PathBuf,
    encoders: HashSet<String>,
    keep_frame_times: [&'static str; 2],
    /// For files between two passes. It is also the working directory, so that options which
    /// cannot escape a path can use a plain file name.
    folder: TempDir,
}

/// One start of FFmpeg.
pub(super) struct Run<'a> {
    pub command: Command,
    /// Length of the result in seconds.
    pub length: f64,
    /// The part of the job progress that this run covers.
    pub progress: Range<f32>,
    pub output: Sink<'a>,
}

/// Where a run writes to.
pub(super) enum Sink<'a> {
    /// The result, with the name that FFmpeg has for its format.
    File(&'a OutputFile, &'static str),
    /// A file in the working directory, for the next run.
    Scratch(&'static str),
    /// Only statistics.
    Nothing,
}

impl<'a> Ffmpeg<'a> {
    pub(super) fn new(cx: &'a Context<'a>, input: &Path) -> Result<Self> {
        // The banner has the version, so do not hide it.
        let mut command = Command::new(Program::Ffmpeg.name());
        command.arg("-encoders");
        let mut encoders = HashSet::new();
        let exit = start(cx, command, |line| {
            // Such as ` V....D libx264   description`.
            encoders.extend(line.split_whitespace().nth(1).map(str::to_owned));
        })?;
        Ok(Self {
            cx,
            input: std::path::absolute(input)?,
            encoders,
            keep_frame_times: if is_before_5_1(&exit.stderr) {
                ["-vsync", "vfr"]
            } else {
                ["-fps_mode:v", "vfr"]
            },
            folder: tempfile::Builder::new().prefix("ciut-").tempdir()?,
        })
    }

    /// The first of `names` that this FFmpeg has.
    pub(super) fn encoder(
        &self,
        what: &'static str,
        names: &[&'static str],
    ) -> Result<&'static str> {
        names
            .iter()
            .copied()
            .find(|name| self.encoders.contains(*name))
            .ok_or(Error::EncoderMissing(what))
    }

    /// Options that show each frame as long as in the input. Without them, FFmpeg repeats and drops
    /// frames in some formats but not in others, so the second pass can get other frames than the
    /// first pass, and an MP4 file of a screen recording can get hundreds of frames per second.
    pub(super) fn keep_frame_times(&self) -> [&'static str; 2] {
        self.keep_frame_times
    }

    /// The start of a command that reads the input, or only a part of it, given as start and
    /// length in seconds.
    pub(super) fn command(&self, part: Option<(f64, f64)>) -> Command {
        let mut command = Program::Ffmpeg.command();
        command
            .current_dir(self.folder.path())
            // SVT-AV1 has its own log.
            .env("SVT_LOG", "1")
            .args(["-nostdin", "-v", "error", "-nostats"])
            .args(["-progress", "pipe:1", "-y"]);
        if let Some((start, length)) = part {
            command.args(["-ss", &format!("{start:.6}")]);
            command.args(["-t", &format!("{length:.6}")]);
        }
        add_input(&mut command, &self.input);
        command
    }

    /// Runs FFmpeg and checks that the result is complete.
    pub(super) fn run(&self, run: Run<'_>) -> Result<()> {
        let Run {
            mut command,
            length,
            progress,
            output,
        } = run;
        let is_result = matches!(output, Sink::File(..));
        match output {
            Sink::File(file, format) => {
                command.args(["-f", format]);
                command.arg(file_url(&std::path::absolute(file.path())?));
            }
            Sink::Scratch(name) => {
                command.arg(name);
            }
            Sink::Nothing => {
                command.args(["-f", "null", "-"]);
            }
        }
        let mut position = 0.0;
        let exit = start(self.cx, command, |line| {
            if let Some(seconds) = out_time(line) {
                position = seconds;
                let part = (seconds / length).clamp(0.0, 1.0) as f32;
                self.cx
                    .progress(progress.start + part * (progress.end - progress.start));
            }
        })?;
        if !exit.status.success() {
            return Err(Error::Failed(reason(&exit.stderr)));
        }
        // FFmpeg also succeeds if the input ends too early.
        if is_result && position < length * (1.0 - LENGTH_TOLERANCE) - 1.0 {
            return Err(Error::InvalidInput("it ends too early".into()));
        }
        self.cx.progress(progress.end);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_a_short_reason() {
        assert_eq!(
            reason("\n[mov,mp4 @ 0x55ed] moov atom \u{1b}not found\nfile:a.mp4: Invalid data\n"),
            "moov atom not found"
        );
        assert_eq!(reason(""), "FFmpeg gave no reason");
    }

    #[test]
    fn reads_the_version() {
        let banner =
            |version| format!("ffmpeg version N-1\n  libavutil 1. 2. 3 / 1. 2. 3\n  {version}");
        assert!(is_before_5_1(&banner(
            "libavcodec     58.134.100 / 58.134.100"
        )));
        assert!(is_before_5_1(&banner(
            "libavcodec     59. 18.100 / 59. 18.100"
        )));
        assert!(!is_before_5_1(&banner(
            "libavcodec     59. 37.100 / 59. 37.100"
        )));
        assert!(!is_before_5_1(&banner(
            "libavcodec     62. 11.100 / 62. 11.100"
        )));
        assert!(!is_before_5_1(""));
    }

    #[test]
    fn reads_the_position() {
        assert_eq!(out_time("out_time_us=1500000"), Some(1.5));
        assert_eq!(out_time("out_time_us=N/A"), None);
        assert_eq!(out_time("speed=2x"), None);
    }
}

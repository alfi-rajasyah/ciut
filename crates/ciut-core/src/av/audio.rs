use std::{path::PathBuf, process::Command, str::FromStr};

use super::{
    ffmpeg::{Ffmpeg, Run, Sink},
    fit::{fit, total_rate},
    job, keep_extension,
    probe::{Audio, Info, probe},
};
use crate::{Context, Destination, Error, FileKind, Job, Mode, OutputFile, Preset, Result, Task};

/// A format for audio files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    /// AAC in an M4A file, which can hold a title and a cover. Players accept it like a bare AAC
    /// file.
    Aac,
    Opus,
}

impl AudioFormat {
    pub const ALL: [Self; 3] = [Self::Mp3, Self::Aac, Self::Opus];

    /// The name in the CLI.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::Opus => "opus",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "m4a",
            Self::Opus => "opus",
        }
    }

    fn file(self) -> File {
        match self {
            Self::Mp3 => File {
                codec: AudioCodec::Mp3,
                muxer: "mp3",
                cover: true,
            },
            Self::Aac => File {
                codec: AudioCodec::Aac,
                muxer: "ipod",
                cover: true,
            },
            Self::Opus => File {
                codec: AudioCodec::Opus,
                muxer: "opus",
                cover: false,
            },
        }
    }
}

impl FromStr for AudioFormat {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|format| format.name().eq_ignore_ascii_case(text))
            .ok_or("expected mp3, aac, or opus")
    }
}

/// Compresses an audio file and keeps its format. WAV and FLAC become MP3, or FLAC in the
/// lossless mode.
#[derive(Clone, Copy, Debug, Default)]
pub struct CompressAudio {
    pub mode: Mode,
    /// Bits per second, instead of the bitrate of the preset.
    pub bitrate: Option<u32>,
}

impl CompressAudio {
    pub fn job(self, input: PathBuf, destination: Destination) -> Result<Job> {
        Ok(job(self, input, destination, &[FileKind::Audio])?.only_if_smaller())
    }
}

/// Converts an audio file, or saves the sound of a video.
#[derive(Clone, Copy, Debug)]
pub struct ConvertAudio {
    pub format: AudioFormat,
    /// Bits per second. Without it, audio that already has the right codec is copied without
    /// loss.
    pub bitrate: Option<u32>,
}

impl ConvertAudio {
    pub fn job(self, input: PathBuf, destination: Destination) -> Result<Job> {
        job(
            self,
            input,
            destination,
            &[FileKind::Audio, FileKind::Video],
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AudioCodec {
    Mp3,
    Aac,
    Opus,
    Flac,
}

impl AudioCodec {
    /// The name that ffprobe gives it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::Opus => "opus",
            Self::Flac => "flac",
        }
    }

    fn encoder(self, ffmpeg: &Ffmpeg<'_>) -> Result<&'static str> {
        match self {
            Self::Mp3 => ffmpeg.encoder("MP3", &["libmp3lame"]),
            Self::Aac => ffmpeg.encoder("AAC", &["aac"]),
            Self::Opus => ffmpeg.encoder("Opus", &["libopus"]),
            Self::Flac => ffmpeg.encoder("FLAC", &["flac"]),
        }
    }

    /// The lowest acceptable bitrate for stereo.
    pub(super) fn lowest_rate(self) -> f64 {
        match self {
            Self::Opus => 24_000.0,
            _ => 48_000.0,
        }
    }

    /// The bitrate for stereo.
    pub(super) fn rate(self, preset: Preset) -> f64 {
        match (preset, self) {
            (Preset::Light, Self::Opus) => 128_000.0,
            (Preset::Light, _) => 192_000.0,
            (Preset::Balanced, Self::Opus) => 96_000.0,
            (Preset::Balanced, _) => 128_000.0,
            (Preset::Max, Self::Opus) => 48_000.0,
            (Preset::Max, Self::Mp3) => 96_000.0,
            (Preset::Max, _) => 80_000.0,
        }
    }

    /// A bitrate that the encoder accepts and that is not higher than `rate`.
    fn allowed(self, rate: f64) -> u32 {
        const MP3: [u32; 14] = [
            32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        match self {
            Self::Mp3 => {
                let fits = MP3
                    .iter()
                    .rev()
                    .find(|step| f64::from(**step) * 1e3 <= rate);
                fits.unwrap_or(&MP3[0]) * 1000
            }
            _ => rate.clamp(8_000.0, 512_000.0) as u32,
        }
    }

    /// Adds the options for one audio track. `track` counts the audio tracks of the output.
    pub(super) fn encode(
        self,
        command: &mut Command,
        ffmpeg: &Ffmpeg<'_>,
        track: usize,
        rate: f64,
    ) -> Result<()> {
        command.args([&format!("-c:a:{track}"), self.encoder(ffmpeg)?]);
        match self {
            Self::Flac => {
                command.args([&format!("-compression_level:a:{track}"), "12"]);
            }
            _ => {
                let rate = self.allowed(rate).to_string();
                command.args([&format!("-b:a:{track}"), &rate]);
            }
        }
        if self == Self::Opus {
            // The encoder refuses some layouts of films, such as 5.1(side).
            command.args([
                &format!("-filter:a:{track}"),
                "aformat=channel_layouts=7.1|6.1|5.1|5.0|quad|3.0|stereo|mono",
            ]);
        }
        Ok(())
    }
}

/// The bitrate for the channels of `track`, from the bitrate for stereo.
pub(super) fn for_channels(track: &Audio, stereo: f64) -> f64 {
    stereo * f64::from(track.channels) / 2.0
}

/// Without this option, a copied part starts too early, and in MKV files the sound then no longer
/// matches the picture.
pub(super) const EXACT_COPY: [&str; 2] = ["-copypriorss:a", "0"];

/// How to write an audio file.
#[derive(Clone, Copy)]
pub(super) struct File {
    pub codec: AudioCodec,
    pub muxer: &'static str,
    /// The format can hold a cover image.
    pub cover: bool,
}

/// What happens to the audio.
#[derive(Clone, Copy)]
pub(super) enum Sound {
    Copy,
    /// Bits per second.
    Encode(f64),
}

impl Task for CompressAudio {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        if self.bitrate.is_some() && !matches!(self.mode, Mode::Preset(_)) {
            return Err(Error::InvalidOptions(
                "choose either a bitrate, a target size, or lossless".into(),
            ));
        }
        let input = cx.input()?;
        let info = probe(cx, input)?;
        let track = first_track(&info)?;
        let lossless_source = is_lossless(&track.codec);
        let (file, extensions) = if self.mode == Mode::Lossless {
            if !lossless_source {
                return Err(Error::InvalidOptions(
                    "only WAV and FLAC have a lossless mode".into(),
                ));
            }
            let file = File {
                codec: AudioCodec::Flac,
                muxer: "flac",
                cover: true,
            };
            (file, &["flac"][..])
        } else if lossless_source {
            (AudioFormat::Mp3.file(), &["mp3"][..])
        } else {
            match info.format.as_str() {
                "mp3" => (AudioFormat::Mp3.file(), &["mp3"][..]),
                "aac" => {
                    let file = File {
                        codec: AudioCodec::Aac,
                        muxer: "adts",
                        cover: false,
                    };
                    (file, &["aac"][..])
                }
                "ogg" => (AudioFormat::Opus.file(), &["opus", "ogg"][..]),
                _ => (AudioFormat::Aac.file(), &["m4a"][..]),
            }
        };
        let extension = keep_extension(input, extensions);
        let ffmpeg = Ffmpeg::new(cx, input)?;
        let encode = |rate: f64| {
            let output = cx.create("compressed", extension)?;
            write(cx, &ffmpeg, &info, file, Sound::Encode(rate), None, &output)?;
            Ok::<_, Error>(output)
        };

        let highest = file.codec.rate(Preset::Light);
        let output = match self.mode {
            Mode::Target {
                bytes,
                keep_smallest,
            } if std::fs::metadata(input)?.len() > bytes => {
                let limit = for_channels(track, highest).max(highest);
                let rate = total_rate(bytes, info.duration).min(limit);
                let lowest = for_channels(track, file.codec.lowest_rate());
                // MP3 has no bitrates in between, and the next lower one would be tried twice.
                let rate = f64::from(file.codec.allowed(rate));
                let lowest = f64::from(file.codec.allowed(lowest));
                fit(bytes, keep_smallest, rate, lowest, |rate| {
                    let file = encode(rate)?;
                    let bytes = file.bytes()?;
                    Ok((file, bytes))
                })?
            }
            // The file already fits, so only save space that costs no quality.
            Mode::Target { .. } | Mode::Lossless => encode(for_channels(track, highest))?,
            Mode::Preset(preset) => encode(
                self.bitrate
                    .map_or(for_channels(track, file.codec.rate(preset)), f64::from),
            )?,
        };
        Ok(vec![output])
    }
}

impl Task for ConvertAudio {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let info = probe(cx, input)?;
        let track = first_track(&info)?;
        if info.audio.len() > 1 {
            cx.warn("only the first audio track is saved");
        }
        let file = self.format.file();
        let sound = match self.bitrate {
            Some(bitrate) => Sound::Encode(bitrate.into()),
            None if track.codec == file.codec.name() => Sound::Copy,
            None => Sound::Encode(for_channels(track, file.codec.rate(Preset::Light))),
        };
        let ffmpeg = Ffmpeg::new(cx, input)?;
        let output = cx.create("", self.format.extension())?;
        write(cx, &ffmpeg, &info, file, sound, None, &output)?;
        Ok(vec![output])
    }
}

fn first_track(info: &Info) -> Result<&Audio> {
    info.audio
        .first()
        .ok_or_else(|| Error::InvalidOptions("the file has no sound".into()))
}

fn is_lossless(codec: &str) -> bool {
    codec.starts_with("pcm_") || matches!(codec, "flac" | "alac")
}

/// Writes the first audio track, or a part of it, with its title and cover.
pub(super) fn write(
    cx: &Context<'_>,
    ffmpeg: &Ffmpeg<'_>,
    info: &Info,
    file: File,
    sound: Sound,
    part: Option<(f64, f64)>,
    output: &OutputFile,
) -> Result<()> {
    let track = first_track(info)?;
    let mut command = ffmpeg.command(part);
    command.args(["-map", &format!("0:{}", track.index)]);
    match sound {
        Sound::Copy => {
            command.args(["-c:a", "copy"]);
            if part.is_some() {
                command.args(EXACT_COPY);
            }
        }
        Sound::Encode(rate) => file.codec.encode(&mut command, ffmpeg, 0, rate)?,
    }
    if let Some(cover) = &info.cover {
        if file.cover && matches!(cover.codec.as_str(), "mjpeg" | "png") {
            command.args(["-map", &format!("0:{}", cover.index), "-c:v", "copy"]);
            command.args(["-disposition:v", "attached_pic"]);
        } else {
            cx.warn("the cover image is not kept");
        }
    }
    if info.format == "ogg" {
        // Ogg files store the title in the track.
        command.args(["-map_metadata", &format!("0:s:{}", track.index)]);
    }
    if file.muxer == "ipod" {
        command.args(["-movflags", "+faststart"]);
    }
    ffmpeg.run(Run {
        command,
        length: part.map_or(info.duration, |(_, length)| length),
        progress: 0.0..1.0,
        output: Sink::File(output, file.muxer),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_rounds_an_mp3_bitrate_up() {
        assert_eq!(AudioCodec::Mp3.allowed(127_999.0), 112_000);
        assert_eq!(AudioCodec::Mp3.allowed(128_000.0), 128_000);
        assert_eq!(AudioCodec::Mp3.allowed(1_000.0), 32_000);
        assert_eq!(AudioCodec::Aac.allowed(127_999.0), 127_999);
    }
}

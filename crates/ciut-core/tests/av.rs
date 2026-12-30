//! Tests with the FFmpeg of this computer. Without FFmpeg they pass and do nothing, except in CI.

use std::{
    env, fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::channel,
    thread,
    time::{Duration, Instant},
};

use ciut_core::{
    Destination, Error, EventKind, Job, Mode, Outcome, Preset, Queue, Result,
    av::{
        AudioFormat, CompressAudio, CompressVideo, ConvertAudio, ConvertVideo, TimeRange, ToGif,
        Trim, VideoCodec, VideoFormat,
    },
};
use serde_json::Value;
use tempfile::TempDir;

/// Two seconds of moving shapes and a tone.
const PICTURE: &str = "testsrc2=s=640x360:r=30:d=2";
const TONE: &str = "sine=440:r=48000:d=2";
const FAST_H264: &[&str] = &["-c:v", "libx264", "-preset", "ultrafast", "-qp", "10"];

struct Folder(TempDir);

impl Folder {
    /// `None` if FFmpeg is missing.
    fn new() -> Option<Self> {
        let found = Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        assert!(found || env::var_os("CI").is_none(), "CI needs FFmpeg");
        if !found {
            eprintln!("skipped, because FFmpeg is not installed");
        }
        found.then(|| Self(tempfile::tempdir().unwrap()))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Makes a file from generated sources.
    fn make(&self, name: &str, sources: &[&str], options: &[&str]) -> PathBuf {
        let path = self.path(name);
        let mut command = Command::new("ffmpeg");
        command.args(["-v", "error", "-nostdin", "-y"]);
        for source in sources {
            if !source.contains('=') {
                command.args(["-i", source]);
            } else {
                command.args(["-f", "lavfi", "-i", source]);
            }
        }
        let status = command.args(options).arg(&path).status().unwrap();
        assert!(status.success(), "cannot make {name}");
        path
    }

    fn video(&self, name: &str) -> PathBuf {
        self.make(name, &[PICTURE, TONE], FAST_H264)
    }

    /// Everything in the folder, to find files that were left behind.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.0.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn run(job: Result<Job>) -> (Outcome, Vec<String>) {
    let (sender, events) = channel();
    let queue = Queue::new(NonZeroUsize::MIN, move |event| {
        let _ = sender.send(event.kind);
    });
    queue.submit(job.unwrap());
    let mut warnings = Vec::new();
    loop {
        match events.recv().unwrap() {
            EventKind::Finished(outcome) => return (outcome, warnings),
            EventKind::Warning(warning) => warnings.push(warning),
            _ => {}
        }
    }
}

/// Runs a job that must succeed with one file and no warning.
fn done(job: Result<Job>) -> PathBuf {
    let (outcome, warnings) = run(job);
    assert_eq!(warnings, [""; 0]);
    saved(outcome)
}

fn saved(outcome: Outcome) -> PathBuf {
    match outcome {
        Outcome::Done(report) => report.outputs[0].path.clone(),
        other => panic!("{other:?}"),
    }
}

fn error(job: Result<Job>) -> Error {
    match run(job).0 {
        Outcome::Failed(error) => error,
        other => panic!("{other:?}"),
    }
}

fn probe(path: &Path) -> Value {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-show_format"])
        .args(["-of", "json"])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn codecs(path: &Path) -> Vec<String> {
    let streams = probe(path)["streams"].as_array().unwrap().clone();
    let name = |stream: &Value| stream["codec_name"].as_str().unwrap().to_owned();
    streams.iter().map(name).collect()
}

fn seconds(path: &Path) -> f64 {
    let duration = probe(path)["format"]["duration"].clone();
    duration.as_str().unwrap().parse().unwrap()
}

fn assert_near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 0.15, "{actual} != {expected}");
}

fn size(path: &Path) -> u64 {
    fs::metadata(path).unwrap().len()
}

fn range(start: f64, end: f64) -> TimeRange {
    TimeRange {
        start: Duration::from_secs_f64(start),
        end: Some(Duration::from_secs_f64(end)),
    }
}

fn target(bytes: u64) -> Mode {
    Mode::Target {
        bytes,
        keep_smallest: false,
    }
}

const BESIDE: Destination = Destination::BesideInput;

#[test]
fn compresses_every_video_format() {
    let Some(folder) = Folder::new() else { return };
    for (name, options, expected) in [
        ("a.mp4", FAST_H264, ["h264", "aac"]),
        ("b.MOV", FAST_H264, ["h264", "aac"]),
        ("c.mkv", FAST_H264, ["h264", "aac"]),
        (
            "d.webm",
            &["-c:v", "libvpx", "-b:v", "9M"][..],
            ["av1", "opus"],
        ),
    ] {
        let input = folder.make(name, &[PICTURE, TONE], options);
        let output = done(ciut_core::compress(input.clone(), Preset::Max, BESIDE));
        let (stem, extension) = name.split_once('.').unwrap();
        assert_eq!(
            output,
            folder.path(&format!("{stem}-compressed.{extension}"))
        );
        assert!(size(&output) < size(&input));
        assert_eq!(codecs(&output), expected, "{name}");
        assert_near(seconds(&output), 2.0);
    }
}

#[test]
fn compresses_with_the_chosen_codec() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.video("a.mp4");
    for (codec, name) in [(VideoCodec::H265, "hevc"), (VideoCodec::Av1, "av1")] {
        let options = CompressVideo {
            codec: Some(codec),
            ..CompressVideo::default()
        };
        let output = done(options.job(input.clone(), BESIDE));
        assert_eq!(codecs(&output)[0], name);
    }
}

#[test]
fn replaces_a_video_in_place() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.video("a.mp4");
    let before = size(&input);
    let job = ciut_core::compress(input.clone(), Preset::Max, Destination::InPlace);
    assert_eq!(done(job), input.canonicalize().unwrap());
    assert!(size(&input) < before);
    assert_eq!(folder.names(), ["a.mp4"]);
}

#[test]
fn a_video_fits_in_the_target() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.video("a.mp4");
    for (codec, bytes) in [
        (VideoCodec::H264, 300_000),
        (VideoCodec::H265, 120_000),
        (VideoCodec::Av1, 120_000),
    ] {
        let options = CompressVideo {
            mode: target(bytes),
            codec: Some(codec),
        };
        let output = done(options.job(input.clone(), BESIDE));
        let result = size(&output);
        assert!(result <= bytes, "{codec:?}: {result}");
        assert!(result > bytes / 3, "{codec:?}: {result}");
        assert_near(seconds(&output), 2.0);
    }
}

#[test]
fn reports_the_smallest_possible_video() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.video("a.mp4");
    let smallest = match error(ciut_core::compress(input.clone(), target(2_000), BESIDE)) {
        Error::TargetNotReached { smallest } => smallest,
        other => panic!("{other:?}"),
    };
    assert!(smallest > 2_000);
    assert_eq!(folder.names(), ["a.mp4"]);

    let mode = Mode::Target {
        bytes: 2_000,
        keep_smallest: true,
    };
    let output = done(ciut_core::compress(input, mode, BESIDE));
    assert_eq!(size(&output), smallest);
}

#[test]
fn converts_without_loss_if_possible() {
    let Some(folder) = Folder::new() else { return };
    let convert = |input: &Path, format| {
        let options = ConvertVideo {
            format,
            codec: None,
        };
        done(options.job(input.to_owned(), BESIDE))
    };
    let input = folder.video("a.mp4");
    let mkv = convert(&input, VideoFormat::Mkv);
    assert_eq!(mkv, folder.path("a.mkv"));
    let packets = |path: &Path| {
        let output = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:v", "-f", "framemd5", "-"])
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let hash = |line: &str| line.rsplit(',').next().unwrap().trim().to_owned();
        let lines = text.lines().filter(|line| !line.starts_with('#'));
        lines.map(hash).collect::<Vec<_>>()
    };
    assert_eq!(packets(&input), packets(&mkv));
    assert_eq!(codecs(&convert(&mkv, VideoFormat::Mov)), ["h264", "aac"]);
    let webm = convert(&mkv, VideoFormat::WebM);
    assert_eq!(codecs(&webm), ["av1", "opus"]);
    // The name is taken, so the result gets a number.
    let mp4 = convert(&webm, VideoFormat::Mp4);
    assert_eq!(mp4, folder.path("a-2.mp4"));
    assert_eq!(codecs(&mp4), ["av1", "aac"]);
}

#[test]
fn keeps_subtitles_and_all_audio_tracks() {
    let Some(folder) = Folder::new() else { return };
    let subtitle = folder.path("a.srt");
    fs::write(&subtitle, "1\n00:00:00,500 --> 00:00:01,500\nHello\n").unwrap();
    let mut options = vec!["-map", "0", "-map", "1", "-map", "1", "-map", "2"];
    options.extend(FAST_H264);
    options.extend(["-ac:a:0", "1", "-c:s", "srt"]);
    let sources = [PICTURE, TONE, subtitle.to_str().unwrap()];
    let input = folder.make("a.mkv", &sources, &options);
    let options = ConvertVideo {
        format: VideoFormat::Mp4,
        codec: None,
    };
    // The audio codec of MKV files is Vorbis or AC-3, depending on how FFmpeg was built.
    let output = done(options.job(input, BESIDE));
    let codecs = codecs(&output);
    assert_eq!(codecs.len(), 4, "{codecs:?}");
    assert_eq!(codecs[3], "mov_text");
}

#[test]
fn keeps_the_time_of_every_frame() {
    let Some(folder) = Folder::new() else { return };
    // The picture starts after the sound and has gaps, as in a screen recording.
    let picture = format!("{PICTURE},select='lt(mod(n,7),4)',setpts=PTS+0.2/TB");
    let input = folder.make("a.mkv", &[&picture, TONE], FAST_H264);
    let frames = |path: &Path| probe(path)["streams"][0]["nb_frames"].clone();
    let convert = |codec| {
        let options = ConvertVideo {
            format: VideoFormat::Mp4,
            codec,
        };
        done(options.job(input.clone(), BESIDE))
    };
    let copy = convert(None);
    assert_eq!(frames(&copy), "36");
    assert_eq!(frames(&convert(Some(VideoCodec::H264))), "36");
    for codec in [VideoCodec::H264, VideoCodec::H265] {
        // Both passes must get the same frames.
        let options = CompressVideo {
            mode: target(size(&copy) / 4),
            codec: Some(codec),
        };
        assert_eq!(frames(&done(options.job(copy.clone(), BESIDE))), "36");
    }
}

#[test]
fn a_subtitle_at_the_start_does_not_move_a_part() {
    let Some(folder) = Folder::new() else { return };
    let subtitle = folder.path("a.srt");
    let text = "1\n00:00:00,100 --> 00:00:01,500\nHello\n\n2\n00:00:01,400 --> 00:00:01,600\nYou\n";
    fs::write(&subtitle, text).unwrap();
    let sources = [PICTURE, TONE, subtitle.to_str().unwrap()];
    for (name, codec) in [("a.mkv", "srt"), ("b.mp4", "mov_text")] {
        let mut options = FAST_H264.to_vec();
        options.extend(["-map", "0", "-map", "1", "-map", "2", "-c:s", codec]);
        let options = Trim {
            range: range(1.0, 1.8),
            fast: false,
        }
        .job(folder.make(name, &sources, &options), BESIDE);
        let output = done(options);
        assert_near(seconds(&output), 0.8);
        assert_eq!(codecs(&output).len(), 3);
    }
}

#[test]
fn trims_exactly() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.video("a.mp4");
    let trim = |input: &Path, fast| {
        let options = Trim {
            range: range(0.5, 1.5),
            fast,
        };
        done(options.job(input.to_owned(), BESIDE))
    };
    let exact = trim(&input, false);
    assert_eq!(exact, folder.path("a-trimmed.mp4"));
    assert_near(seconds(&exact), 1.0);
    assert_eq!(codecs(&trim(&input, true)), ["h264", "aac"]);
    for name in ["b.mp3", "c.m4a", "d.wav", "e.flac", "f.opus"] {
        let input = folder.make(name, &[TONE], &[]);
        assert_near(seconds(&trim(&input, false)), 1.0);
    }
    let late = Trim {
        range: range(5.0, 6.0),
        fast: false,
    };
    assert_eq!(error(late.job(input, BESIDE)).code(), "invalid_options");
}

#[test]
fn a_part_keeps_sound_and_picture_together() {
    let Some(folder) = Folder::new() else { return };
    for name in ["a.mp4", "b.mkv"] {
        // All frames depend on the first one, so the sound is copied from the middle of a group.
        let mut options = FAST_H264.to_vec();
        options.extend(["-g", "600", "-c:a", "aac"]);
        let input = folder.make(name, &[PICTURE, TONE], &options);
        let options = Trim {
            range: range(1.2, 1.8),
            fast: false,
        };
        let info = probe(&done(options.job(input, BESIDE)));
        for stream in info["streams"].as_array().unwrap() {
            let start = stream["start_time"].as_str().unwrap().parse().unwrap();
            assert_near(start, 0.0);
        }
    }
}

#[test]
fn saves_the_sound_of_a_video() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.video("a.mp4");
    for (format, name, codec) in [
        (AudioFormat::Mp3, "a.mp3", "mp3"),
        (AudioFormat::Aac, "a.m4a", "aac"),
        (AudioFormat::Opus, "a.opus", "opus"),
    ] {
        let options = ConvertAudio {
            format,
            bitrate: None,
        };
        let output = done(options.job(input.clone(), BESIDE));
        assert_eq!(output, folder.path(name));
        assert_eq!(codecs(&output), [codec]);
        assert_near(seconds(&output), 2.0);
    }
    let silent = folder.make("silent.mp4", &[PICTURE], FAST_H264);
    let options = ConvertAudio {
        format: AudioFormat::Mp3,
        bitrate: None,
    };
    assert_eq!(error(options.job(silent, BESIDE)).code(), "invalid_options");
}

#[test]
fn compresses_every_audio_format() {
    let Some(folder) = Folder::new() else { return };
    let loud = &["-ac", "2", "-b:a", "256k", "-metadata", "title=Test"][..];
    for (name, expected) in [
        ("a.mp3", "a-compressed.mp3"),
        ("b.m4a", "b-compressed.m4a"),
        ("c.aac", "c-compressed.aac"),
        ("d.opus", "d-compressed.opus"),
        ("e.ogg", "e-compressed.ogg"),
        ("f.wav", "f-compressed.mp3"),
        ("g.flac", "g-compressed.mp3"),
    ] {
        // Some versions of FFmpeg have no Vorbis encoder, and then put FLAC in an OGG file.
        let mut options = loud.to_vec();
        if name == "e.ogg" {
            options.extend(["-c:a", "libopus"]);
        }
        let input = folder.make(name, &["anoisesrc=r=48000:d=3"], &options);
        let output = done(ciut_core::compress(input.clone(), Preset::Max, BESIDE));
        assert_eq!(output, folder.path(expected));
        assert!(size(&output) < size(&input));
        if name != "c.aac" {
            assert_near(seconds(&output), 3.0);
            let info = probe(&output);
            let title = |tags: &Value| {
                let title = tags.get("title").or(tags.get("TITLE"))?;
                title.as_str().map(str::to_owned)
            };
            let title =
                title(&info["format"]["tags"]).or_else(|| title(&info["streams"][0]["tags"]));
            assert_eq!(title.as_deref(), Some("Test"), "{name}");
        }
    }
}

#[test]
fn audio_fits_in_the_target() {
    let Some(folder) = Folder::new() else { return };
    for name in ["a.mp3", "b.m4a", "c.opus"] {
        let input = folder.make(
            name,
            &["anoisesrc=r=48000:d=10"],
            &["-ac", "2", "-b:a", "256k"],
        );
        let output = done(ciut_core::compress(input, target(130_000), BESIDE));
        assert!((80_000..=130_000).contains(&size(&output)), "{name}");
    }
}

#[test]
fn compresses_wav_without_loss() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.make("a.wav", &[TONE], &[]);
    let output = done(ciut_core::compress(input, Mode::Lossless, BESIDE));
    assert_eq!(codecs(&output), ["flac"]);
    let lossy = folder.make("b.mp3", &[TONE], &[]);
    let error = error(ciut_core::compress(lossy, Mode::Lossless, BESIDE));
    assert_eq!(error.code(), "invalid_options");
}

#[test]
fn uses_the_chosen_bitrate() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.make("a.mp3", &["anoisesrc=r=48000:d=3"], &["-b:a", "256k"]);
    let options = CompressAudio {
        bitrate: Some(64_000),
        ..CompressAudio::default()
    };
    let output = done(options.job(input, BESIDE));
    assert_eq!(probe(&output)["streams"][0]["bit_rate"], "64000");
}

#[test]
fn makes_a_gif() {
    let Some(folder) = Folder::new() else { return };
    let input = folder.video("a.mp4");
    let options = ToGif {
        range: range(0.5, 1.5),
        width: 200,
        fps: 10,
    };
    let output = done(options.job(input, BESIDE));
    assert_eq!(output, folder.path("a.gif"));
    let info = probe(&output);
    assert_eq!(info["streams"][0]["codec_name"], "gif");
    assert_eq!(info["streams"][0]["width"], 200);
    assert_eq!(info["streams"][0]["avg_frame_rate"], "10/1");
    assert_near(seconds(&output), 1.0);
}

#[test]
fn makes_whole_frames_of_a_dvd() {
    let Some(folder) = Folder::new() else { return };
    let picture = "testsrc2=s=720x576:r=50:d=2,interlace,setsar=64/45";
    let options = ["-c:v", "mpeg2video", "-q:v", "2", "-flags", "+ildct+ilme"];
    let input = folder.make("a.mkv", &[picture], &options);
    let interlaced_frames = |path: &Path| -> u32 {
        let output = Command::new("ffmpeg")
            .args(["-nostdin", "-hide_banner", "-i"])
            .arg(path)
            .args(["-vf", "idet", "-f", "null", "-"])
            .output()
            .unwrap();
        // Such as `Multi frame detection: TFF:    50 BFF:     0 Progressive:     0`.
        let log = String::from_utf8_lossy(&output.stderr).into_owned();
        let line = log.lines().rfind(|line| line.contains("Multi frame"));
        let words: Vec<_> = line.unwrap().split_whitespace().collect();
        let after = |name| words.iter().position(|word| *word == name).unwrap() + 1;
        words[after("TFF:")].parse::<u32>().unwrap() + words[after("BFF:")].parse::<u32>().unwrap()
    };
    assert!(interlaced_frames(&input) > 40);
    let job = CompressVideo::default().job(input.clone(), BESIDE);
    let output = done(job);
    assert_eq!(interlaced_frames(&output), 0);
    assert_eq!(probe(&output)["streams"][0]["display_aspect_ratio"], "16:9");

    let options = ToGif {
        range: TimeRange::default(),
        width: 320,
        fps: 10,
    };
    let info = probe(&done(options.job(input, BESIDE)));
    assert_eq!(info["streams"][0]["width"], 320);
    assert_eq!(info["streams"][0]["height"], 180);
}

#[test]
fn stops_when_cancelled() {
    let Some(folder) = Folder::new() else { return };
    let long = "testsrc2=s=1280x720:r=30:d=60";
    let input = folder.make("a.mp4", &[long], FAST_H264);
    let (sender, events) = channel();
    let queue = Queue::new(NonZeroUsize::MIN, move |event| {
        let _ = sender.send(event.kind);
    });
    let id = queue.submit(ciut_core::compress(input, Preset::Light, BESIDE).unwrap());
    // Wait until FFmpeg writes.
    while !matches!(events.recv().unwrap(), EventKind::Progress(1..)) {}
    let cancelled = Instant::now();
    queue.cancel(id);
    let outcome = events.iter().find_map(|event| match event {
        EventKind::Finished(outcome) => Some(outcome),
        _ => None,
    });
    assert!(matches!(outcome, Some(Outcome::Cancelled)));
    assert!(cancelled.elapsed() < Duration::from_secs(2));
    // Windows can take a moment to release a file of a stopped program.
    thread::sleep(Duration::from_millis(50));
    assert_eq!(folder.names(), ["a.mp4"]);
}

#[test]
fn rejects_files_that_are_not_what_they_seem() {
    let Some(folder) = Folder::new() else { return };
    // FFmpeg would open the files that a playlist names.
    let secret = folder.make("secret.wav", &[TONE], &[]);
    let playlist = folder.path("playlist.mp4");
    let entries = format!("ffconcat version 1.0\nfile '{}'\n", secret.display());
    fs::write(&playlist, entries).unwrap();
    let text = folder.path("text.mp3");
    fs::write(&text, "not a sound").unwrap();
    let whole = folder.make("whole.mp4", &["testsrc2=d=10"], &["-movflags", "faststart"]);
    let half = folder.path("half.mp4");
    let content = fs::read(&whole).unwrap();
    fs::write(&half, &content[..content.len() / 2]).unwrap();
    let before = folder.names();
    for input in [playlist, text, half] {
        let error = error(ciut_core::compress(input.clone(), Preset::Max, BESIDE));
        assert_eq!(error.code(), "invalid_input", "{}", input.display());
    }
    assert_eq!(folder.names(), before);
}

#[test]
fn accepts_difficult_names_and_odd_sizes() {
    let Some(folder) = Folder::new() else { return };
    let source = folder.make("odd.mkv", &["testsrc2=s=321x181:d=2"], &["-c:v", "ffv1"]);
    let input = folder.path("-i 100% [a]'é.mkv");
    fs::rename(source, &input).unwrap();
    let output = done(ciut_core::compress(input, target(60_000), BESIDE));
    assert_eq!(output, folder.path("-i 100% [a]'é-compressed.mkv"));
}

#[test]
fn needs_a_fitting_extension() {
    let unsupported = |job: Result<Job>| matches!(job, Err(Error::Unsupported));
    let video = CompressVideo::default();
    assert!(unsupported(video.job("a.mp3".into(), BESIDE)));
    assert!(unsupported(ToGif::default().job("a.jpg".into(), BESIDE)));
    let audio = CompressAudio::default();
    assert!(unsupported(audio.job("a.mp4".into(), BESIDE)));
}

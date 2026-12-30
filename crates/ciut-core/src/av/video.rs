use std::{path::PathBuf, process::Command, str::FromStr};

use super::{
    audio::{AudioCodec, EXACT_COPY, for_channels},
    ffmpeg::{Ffmpeg, Run, Sink},
    fit::{fit, total_rate},
    job, keep_extension,
    probe::{Audio, Info, Video, probe},
};
use crate::{Context, Destination, Error, FileKind, Job, Mode, OutputFile, Preset, Result, Task};

/// Short sides that a target size may scale a video down to.
const SHORT_SIDES: [u32; 6] = [1080, 720, 540, 480, 360, 240];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    /// Plays everywhere.
    H264,
    /// Smaller than H.264, slower, and not supported by every player.
    H265,
    /// The smallest. Only new devices play it well.
    Av1,
}

impl VideoCodec {
    pub const ALL: [Self; 3] = [Self::H264, Self::H265, Self::Av1];

    /// The name in the CLI.
    pub fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Av1 => "av1",
        }
    }

    /// The codec that replaces the one of the input. A newer codec must not become an older one,
    /// because the result would be larger or worse.
    fn after(video: &Video) -> Self {
        match video.codec.as_str() {
            "av1" | "vp9" => Self::Av1,
            "hevc" => Self::H265,
            _ if video.hdr => Self::H265,
            _ => Self::H264,
        }
    }

    fn encoder(self, ffmpeg: &Ffmpeg<'_>) -> Result<&'static str> {
        match self {
            Self::H264 => ffmpeg.encoder("H.264", &["libx264"]),
            Self::H265 => ffmpeg.encoder("H.265", &["libx265"]),
            Self::Av1 => ffmpeg.encoder("AV1", &["libsvtav1", "libaom-av1"]),
        }
    }

    /// The constant quality of a preset. Each codec has its own scale.
    fn quality(self, preset: Preset) -> u32 {
        match (self, preset) {
            (Self::H264, Preset::Light) => 20,
            (Self::H264, Preset::Balanced) => 24,
            (Self::H264, Preset::Max) => 29,
            (Self::H265, Preset::Light) => 22,
            (Self::H265, Preset::Balanced) => 27,
            (Self::H265, Preset::Max) => 32,
            (Self::Av1, Preset::Light) => 27,
            (Self::Av1, Preset::Balanced) => 35,
            (Self::Av1, Preset::Max) => 45,
        }
    }

    /// Bits that a pixel needs, compared to H.264.
    fn need(self) -> f64 {
        match self {
            Self::H264 => 1.0,
            Self::H265 => 0.7,
            Self::Av1 => 0.6,
        }
    }
}

impl FromStr for VideoCodec {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|codec| codec.name().eq_ignore_ascii_case(text))
            .ok_or("expected h264, h265, or av1")
    }
}

/// A container format for videos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    Mp4,
    Mkv,
    WebM,
    Mov,
}

impl VideoFormat {
    pub const ALL: [Self; 4] = [Self::Mp4, Self::Mkv, Self::WebM, Self::Mov];

    /// The name in the CLI, and the file extension.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::WebM => "webm",
            Self::Mov => "mov",
        }
    }

    fn muxer(self) -> &'static str {
        match self {
            Self::Mkv => "matroska",
            other => other.name(),
        }
    }

    /// The format of an existing file. FFmpeg does not tell similar formats apart, so the
    /// extension decides between them.
    pub(super) fn of(info: &Info, input: &std::path::Path) -> Self {
        let has = |extension: &str| {
            input
                .extension()
                .is_some_and(|current| current.eq_ignore_ascii_case(extension))
        };
        match (info.format.contains("matroska"), has("webm"), has("mov")) {
            (true, true, _) => Self::WebM,
            (true, false, _) => Self::Mkv,
            (false, _, true) => Self::Mov,
            (false, _, false) => Self::Mp4,
        }
    }

    fn can_encode(self, codec: VideoCodec) -> bool {
        match self {
            Self::WebM => codec == VideoCodec::Av1,
            // FFmpeg refuses it, and some versions then never end.
            Self::Mov => codec != VideoCodec::Av1,
            Self::Mp4 | Self::Mkv => true,
        }
    }

    /// Players expect these codecs in this format, so a conversion can copy them.
    fn can_copy_video(self, codec: &str) -> bool {
        match self {
            Self::Mkv => true,
            Self::Mp4 => matches!(codec, "h264" | "hevc" | "av1"),
            Self::Mov => matches!(codec, "h264" | "hevc" | "prores"),
            Self::WebM => matches!(codec, "vp8" | "vp9" | "av1"),
        }
    }

    fn can_copy_audio(self, codec: &str) -> bool {
        match self {
            Self::Mkv => true,
            Self::Mp4 => matches!(codec, "aac" | "mp3" | "ac3" | "eac3"),
            Self::Mov => matches!(codec, "aac" | "alac" | "ac3") || codec.starts_with("pcm_s"),
            Self::WebM => matches!(codec, "opus" | "vorbis"),
        }
    }

    fn audio_codec(self) -> AudioCodec {
        match self {
            Self::WebM => AudioCodec::Opus,
            _ => AudioCodec::Aac,
        }
    }

    /// The codec that a subtitle track needs, or `None` if the format cannot hold it.
    fn subtitle_codec(self, codec: &str) -> Option<&'static str> {
        let is_text = matches!(
            codec,
            "subrip" | "ass" | "ssa" | "webvtt" | "mov_text" | "text"
        );
        match self {
            Self::Mkv if codec == "mov_text" => Some("srt"),
            Self::Mkv => Some("copy"),
            _ if !is_text => None,
            Self::WebM if codec == "webvtt" => Some("copy"),
            Self::WebM => Some("webvtt"),
            Self::Mp4 | Self::Mov if codec == "mov_text" => Some("copy"),
            Self::Mp4 | Self::Mov => Some("mov_text"),
        }
    }
}

impl FromStr for VideoFormat {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|format| format.name().eq_ignore_ascii_case(text))
            .ok_or("expected mp4, mkv, webm, or mov")
    }
}

/// Compresses a video and keeps its format.
#[derive(Clone, Copy, Debug, Default)]
pub struct CompressVideo {
    pub mode: Mode,
    /// Without it, the codec depends on the codec of the input.
    pub codec: Option<VideoCodec>,
}

impl CompressVideo {
    pub fn job(self, input: PathBuf, destination: Destination) -> Result<Job> {
        Ok(job(self, input, destination, &[FileKind::Video])?.only_if_smaller())
    }
}

/// Changes the format of a video. Tracks that fit the new format are copied without loss.
#[derive(Clone, Copy, Debug)]
pub struct ConvertVideo {
    pub format: VideoFormat,
    /// Encodes the video with this codec, even if it could be copied.
    pub codec: Option<VideoCodec>,
}

impl ConvertVideo {
    pub fn job(self, input: PathBuf, destination: Destination) -> Result<Job> {
        job(self, input, destination, &[FileKind::Video])
    }
}

/// What happens to the video track.
#[derive(Clone, Copy, Debug)]
pub(super) enum Picture {
    Copy,
    Quality(VideoCodec, Preset),
    /// Bits per second, with an optional new short side.
    Rate(VideoCodec, f64, Option<u32>),
}

/// What happens to the audio tracks.
#[derive(Clone, Copy, Debug)]
pub(super) enum Sound {
    Copy,
    /// Copies tracks that fit the format, and encodes the others in high quality.
    CopyIfPossible,
    /// Encodes every track with this bitrate for stereo, unless it already is as small.
    AtMost(f64),
}

/// Everything that decides how a video is written.
pub(super) struct Recipe<'a> {
    pub info: &'a Info,
    pub format: VideoFormat,
    pub picture: Picture,
    pub sound: Sound,
    /// Start and length in seconds.
    pub part: Option<(f64, f64)>,
}

impl Task for CompressVideo {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        if self.mode == Mode::Lossless {
            return Err(Error::InvalidOptions("video has no lossless mode".into()));
        }
        let input = cx.input()?;
        let info = probe(cx, input)?;
        let video = video_of(&info)?;
        let format = VideoFormat::of(&info, input);
        let codec = choose_codec(video, format, self.codec)?;
        warn_about_lost_tracks(cx, &info, format);
        let extension = keep_extension(input, &[format.name()]);
        let ffmpeg = Ffmpeg::new(cx, input)?;
        let write = |picture, sound| {
            let output = cx.create("compressed", extension)?;
            let recipe = Recipe {
                info: &info,
                format,
                picture,
                sound,
                part: None,
            };
            recipe.write(&ffmpeg, &output)?;
            Ok::<_, Error>(output)
        };

        let output = match self.mode {
            Mode::Target {
                bytes,
                keep_smallest,
            } if std::fs::metadata(input)?.len() > bytes => {
                let seconds = info.duration;
                let total = total_rate(bytes, seconds);
                let stereo = sound_rate(format.audio_codec(), total);
                let sound: f64 = info.audio.iter().map(|t| for_channels(t, stereo)).sum();
                // Every frame and every packet needs some bytes in the container.
                let container = 2_000.0 + 100.0 * video.fps.min(60.0);
                let lowest = density(codec, video, short_sides(video).last(), LOWEST_DENSITY);
                fit(
                    bytes,
                    keep_smallest,
                    total - sound - container,
                    lowest,
                    |rate| {
                        let side = side_for(codec, video, rate);
                        let file = write(Picture::Rate(codec, rate, side), Sound::AtMost(stereo))?;
                        let bytes = file.bytes()?;
                        Ok((file, bytes))
                    },
                )?
            }
            // The file already fits, so only save space that costs almost no quality.
            Mode::Target { .. } | Mode::Lossless => write(
                Picture::Quality(codec, Preset::Light),
                Sound::AtMost(format.audio_codec().rate(Preset::Light)),
            )?,
            Mode::Preset(preset) => write(
                Picture::Quality(codec, preset),
                Sound::AtMost(format.audio_codec().rate(preset)),
            )?,
        };
        Ok(vec![output])
    }
}

impl Task for ConvertVideo {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let info = probe(cx, input)?;
        let video = video_of(&info)?;
        let picture = if self.codec.is_none() && self.format.can_copy_video(&video.codec) {
            Picture::Copy
        } else {
            // The new format is usually for a player that does not know the newer codecs.
            let usual = match self.format {
                VideoFormat::WebM => VideoCodec::Av1,
                _ if video.hdr => VideoCodec::H265,
                _ => VideoCodec::H264,
            };
            let codec = choose_codec(video, self.format, self.codec.or(Some(usual)))?;
            Picture::Quality(codec, Preset::Light)
        };
        warn_about_lost_tracks(cx, &info, self.format);
        let ffmpeg = Ffmpeg::new(cx, input)?;
        let output = cx.create("", self.format.name())?;
        let recipe = Recipe {
            info: &info,
            format: self.format,
            picture,
            sound: Sound::CopyIfPossible,
            part: None,
        };
        recipe.write(&ffmpeg, &output)?;
        Ok(vec![output])
    }
}

pub(super) fn video_of(info: &Info) -> Result<&Video> {
    match &info.video {
        Some(video) if video.width > 0 && video.height > 0 => Ok(video),
        Some(_) => Err(Error::InvalidInput("the picture has no size".into())),
        None => Err(Error::InvalidOptions("the file has no picture".into())),
    }
}

pub(super) fn choose_codec(
    video: &Video,
    format: VideoFormat,
    wanted: Option<VideoCodec>,
) -> Result<VideoCodec> {
    let codec = match wanted {
        Some(codec) => codec,
        None if format == VideoFormat::WebM => VideoCodec::Av1,
        None => match VideoCodec::after(video) {
            codec if format.can_encode(codec) => codec,
            _ => VideoCodec::H265,
        },
    };
    if !format.can_encode(codec) {
        let reason = match format {
            VideoFormat::WebM => "WebM needs the AV1 codec",
            _ => "MOV cannot hold AV1, use H.264 or H.265",
        };
        return Err(Error::InvalidOptions(reason.into()));
    }
    if video.hdr && codec == VideoCodec::H264 {
        return Err(Error::InvalidOptions(
            "H.264 cannot keep the HDR colors of this video, use H.265 or AV1".into(),
        ));
    }
    Ok(codec)
}

pub(super) fn warn_about_lost_tracks(cx: &Context<'_>, info: &Info, format: VideoFormat) {
    if info.video_tracks > 1 {
        cx.warn("only the first video track is kept");
    }
    let lost = |codec: &str| format.subtitle_codec(codec).is_none();
    if info.subtitles.iter().any(|track| lost(&track.codec)) {
        cx.warn("this format cannot keep subtitles that are images");
    }
}

impl Recipe<'_> {
    /// Writes the video, in two passes if the bitrate must be exact.
    pub(super) fn write(&self, ffmpeg: &Ffmpeg<'_>, output: &OutputFile) -> Result<()> {
        let length = self.part.map_or(self.info.duration, |(_, length)| length);
        let two_passes = matches!(
            self.picture,
            Picture::Rate(VideoCodec::H264 | VideoCodec::H265, ..)
        );
        let mut start = 0.0;
        if two_passes {
            let mut command = ffmpeg.command(self.part);
            self.add_video(&mut command, ffmpeg, Some(1))?;
            start = 0.4;
            ffmpeg.run(Run {
                command,
                length,
                progress: 0.0..start,
                output: Sink::Nothing,
            })?;
        }
        let mut command = ffmpeg.command(self.part);
        self.add_video(&mut command, ffmpeg, two_passes.then_some(2))?;
        for (number, track) in self.info.audio.iter().enumerate() {
            self.add_audio(&mut command, ffmpeg, number, track)?;
        }
        let subtitles = self
            .info
            .subtitles
            .iter()
            .filter_map(|track| Some((track, self.format.subtitle_codec(&track.codec)?)));
        for (number, (track, codec)) in subtitles.enumerate() {
            command.args(["-map", &format!("0:{}", track.index)]);
            command.args([&format!("-c:s:{number}"), codec]);
        }
        if self.part.is_some() {
            // A subtitle from before the start would move everything else to a later time.
            command.args(["-copypriorss:s", "0"]);
        }
        if self.format == VideoFormat::Mkv {
            // Fonts for the subtitles.
            command.args(["-map", "0:t?", "-c:t", "copy"]);
        }
        if matches!(self.format, VideoFormat::Mp4 | VideoFormat::Mov) {
            // Lets a player start before it has the whole file.
            command.args(["-movflags", "+faststart"]);
        }
        ffmpeg.run(Run {
            command,
            length,
            progress: start..1.0,
            output: Sink::File(output, self.format.muxer()),
        })
    }

    fn add_video(
        &self,
        command: &mut Command,
        ffmpeg: &Ffmpeg<'_>,
        pass: Option<u8>,
    ) -> Result<()> {
        let video = video_of(self.info)?;
        command.args(["-map", &format!("0:{}", video.index)]);
        let is_h265 = match self.picture {
            Picture::Copy => video.codec == "hevc",
            Picture::Quality(codec, _) | Picture::Rate(codec, ..) => codec == VideoCodec::H265,
        };
        if is_h265 && matches!(self.format, VideoFormat::Mp4 | VideoFormat::Mov) {
            // Apple players need this name.
            command.args(["-tag:v", "hvc1"]);
        }
        let (codec, side) = match self.picture {
            Picture::Copy => {
                command.args(["-c:v", "copy"]);
                return Ok(());
            }
            Picture::Quality(codec, _) => (codec, None),
            Picture::Rate(codec, _, side) => (codec, side),
        };

        let encoder = codec.encoder(ffmpeg)?;
        command.args(["-c:v", encoder]);
        command.args(ffmpeg.keep_frame_times());
        command.args(match encoder {
            "libsvtav1" => ["-preset", "8"],
            "libaom-av1" => ["-cpu-used", "6"],
            _ => ["-preset", "medium"],
        });
        match self.picture {
            Picture::Copy => {}
            Picture::Quality(_, preset) => {
                command.args(["-crf", &codec.quality(preset).to_string()]);
                if encoder == "libaom-av1" {
                    command.args(["-b:v", "0"]);
                }
            }
            Picture::Rate(_, rate, _) => {
                command.args(["-b:v", &format!("{rate:.0}")]);
            }
        }
        // The working directory holds the statistics of the first pass.
        match (codec, pass) {
            (VideoCodec::H264, Some(pass)) => {
                command.args(["-pass:v", &pass.to_string(), "-passlogfile:v", "pass"]);
            }
            (VideoCodec::H265, pass) => {
                let pass = pass.map_or(String::new(), |pass| format!(":pass={pass}:stats=pass"));
                command.args(["-x265-params", &format!("log-level=error{pass}")]);
            }
            _ => {}
        }
        let deep = video.more_than_8_bit && codec != VideoCodec::H264;
        command.args(["-pix_fmt", if deep { "yuv420p10le" } else { "yuv420p" }]);

        let size = side.map_or((video.width, video.height), |side| scaled(video, side));
        // These color formats need an even width and height.
        let even = (even(size.0), even(size.1));
        let scale =
            (even != (video.width, video.height)).then(|| format!("scale={}:{}", even.0, even.1));
        let deinterlace = video.deinterlace().map(str::to_owned);
        let filters: Vec<_> = deinterlace.into_iter().chain(scale).collect();
        if !filters.is_empty() {
            command.args(["-vf", &filters.join(",")]);
        }
        Ok(())
    }

    fn add_audio(
        &self,
        command: &mut Command,
        ffmpeg: &Ffmpeg<'_>,
        number: usize,
        track: &Audio,
    ) -> Result<()> {
        command.args(["-map", &format!("0:{}", track.index)]);
        let codec = self.format.audio_codec();
        let fits = self.format.can_copy_audio(&track.codec);
        let light = codec.rate(Preset::Light);
        let (copy, stereo) = match self.sound {
            Sound::Copy => (true, light),
            Sound::CopyIfPossible => (fits, light),
            Sound::AtMost(stereo) => {
                let limit = for_channels(track, stereo) * 1.1;
                let small = track.bitrate.is_some_and(|rate| f64::from(rate) <= limit);
                (fits && small, stereo)
            }
        };
        if copy {
            command.args([&format!("-c:a:{number}"), "copy"]);
            // A copied picture can start too early, and then the sound must too.
            if self.part.is_some() && !matches!(self.picture, Picture::Copy) {
                command.args(EXACT_COPY);
            }
            Ok(())
        } else {
            codec.encode(command, ffmpeg, number, for_channels(track, stereo))
        }
    }
}

/// Bits for each pixel of H.264 where the picture still looks good.
const GOOD_DENSITY: f64 = 0.05;
/// Where the picture becomes hard to watch.
const LOWEST_DENSITY: f64 = 0.02;

/// The bitrate for a video with this short side.
fn density(codec: VideoCodec, video: &Video, side: Option<&u32>, bits: f64) -> f64 {
    let (width, height) = side.map_or((video.width, video.height), |side| scaled(video, *side));
    let pixels = f64::from(width) * f64::from(height) * video.fps.min(60.0);
    pixels * bits * codec.need()
}

/// The short sides that are smaller than the video, the largest first.
fn short_sides(video: &Video) -> &'static [u32] {
    let short = video.width.min(video.height);
    let first = SHORT_SIDES.iter().position(|side| *side < short);
    &SHORT_SIDES[first.unwrap_or(SHORT_SIDES.len())..]
}

/// The largest short side that looks good with this bitrate, or `None` to keep the size.
fn side_for(codec: VideoCodec, video: &Video, rate: f64) -> Option<u32> {
    let good = |side: Option<&u32>| density(codec, video, side, GOOD_DENSITY) <= rate;
    if good(None) {
        return None;
    }
    let sides = short_sides(video);
    sides
        .iter()
        .find(|side| good(Some(side)))
        .or(sides.last())
        .copied()
}

/// The size of the video with a new short side.
fn scaled(video: &Video, side: u32) -> (u32, u32) {
    let short = video.width.min(video.height).max(1);
    let scale = |length: u32| {
        let length = u64::from(length) * u64::from(side) / u64::from(short);
        u32::try_from(length).unwrap_or(u32::MAX)
    };
    (scale(video.width), scale(video.height))
}

fn even(length: u32) -> u32 {
    (length / 2 * 2).max(2)
}

/// The bitrate for stereo sound in a video with this total bitrate.
fn sound_rate(codec: AudioCodec, total: f64) -> f64 {
    let highest = codec.rate(Preset::Balanced);
    (total * 0.12).clamp(codec.lowest_rate().min(highest), highest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(width: u32, height: u32) -> Video {
        Video {
            index: 0,
            codec: "h264".into(),
            width,
            height,
            fps: 30.0,
            more_than_8_bit: false,
            hdr: false,
            interlaced: false,
        }
    }

    #[test]
    fn scales_down_only_when_the_bitrate_is_low() {
        let side = |rate| side_for(VideoCodec::H264, &video(1080, 1920), rate);
        assert_eq!(side(5e6), None);
        assert_eq!(side(2e6), Some(720));
        assert_eq!(side(1e3), Some(240));
        assert_eq!(side_for(VideoCodec::H264, &video(320, 200), 1e3), None);
        assert_eq!(scaled(&video(1080, 1920), 720), (720, 1280));
    }

    #[test]
    fn keeps_newer_codecs() {
        let mut video = video(640, 360);
        let codec = |video: &Video, format| choose_codec(video, format, None).unwrap();
        assert_eq!(codec(&video, VideoFormat::Mp4), VideoCodec::H264);
        assert_eq!(codec(&video, VideoFormat::WebM), VideoCodec::Av1);
        video.hdr = true;
        assert_eq!(codec(&video, VideoFormat::Mov), VideoCodec::H265);
        assert!(choose_codec(&video, VideoFormat::Mp4, Some(VideoCodec::H264)).is_err());
        video.codec = "vp9".into();
        assert_eq!(codec(&video, VideoFormat::Mkv), VideoCodec::Av1);
        assert!(choose_codec(&video, VideoFormat::WebM, Some(VideoCodec::H265)).is_err());
        assert!(choose_codec(&video, VideoFormat::Mov, Some(VideoCodec::Av1)).is_err());
        assert_eq!(codec(&video, VideoFormat::Mov), VideoCodec::H265);
    }
}

use std::path::PathBuf;

use super::{
    TimeRange,
    audio::{self, AudioCodec},
    ffmpeg::Ffmpeg,
    job, keep_extension,
    probe::{Info, probe},
    video::{Picture, Recipe, Sound, VideoFormat, choose_codec, video_of, warn_about_lost_tracks},
};
use crate::{Context, Destination, FileKind, Job, OutputFile, Preset, Result, Task};

/// Saves the part of a video or audio file between two times.
#[derive(Clone, Copy, Debug)]
pub struct Trim {
    pub range: TimeRange,
    /// Copies a video without loss, which is also much faster. The result can start a few seconds
    /// too early, because a copy can only start at certain frames. Audio files are always copied
    /// and always exact.
    pub fast: bool,
}

impl Trim {
    pub fn job(self, input: PathBuf, destination: Destination) -> Result<Job> {
        job(
            self,
            input,
            destination,
            &[FileKind::Video, FileKind::Audio],
        )
    }
}

impl Task for Trim {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let info = probe(cx, input)?;
        let part = Some(self.range.within(info.duration)?);
        let ffmpeg = Ffmpeg::new(cx, input)?;
        if FileKind::from_path(input) == Some(FileKind::Audio) || info.video.is_none() {
            let (file, extensions) = same_audio_file(&info);
            let sound = match file.codec {
                // A copied FLAC file would keep the length of the original in its header.
                AudioCodec::Flac => audio::Sound::Encode(0.0),
                _ => audio::Sound::Copy,
            };
            let output = cx.create("trimmed", keep_extension(input, extensions))?;
            audio::write(cx, &ffmpeg, &info, file, sound, part, &output)?;
            return Ok(vec![output]);
        }

        let format = VideoFormat::of(&info, input);
        let (picture, sound) = if self.fast {
            (Picture::Copy, Sound::Copy)
        } else {
            let codec = choose_codec(video_of(&info)?, format, None)?;
            (
                Picture::Quality(codec, Preset::Light),
                Sound::CopyIfPossible,
            )
        };
        warn_about_lost_tracks(cx, &info, format);
        let output = cx.create("trimmed", keep_extension(input, &[format.name()]))?;
        let recipe = Recipe {
            info: &info,
            format,
            picture,
            sound,
            part,
        };
        recipe.write(&ffmpeg, &output)?;
        Ok(vec![output])
    }
}

/// How to write a part of an audio file in the format of the whole file.
fn same_audio_file(info: &Info) -> (audio::File, &'static [&'static str]) {
    let (codec, muxer, cover, extensions): (_, _, _, &[&str]) = match info.format.as_str() {
        "mp3" => (AudioCodec::Mp3, "mp3", true, &["mp3"]),
        "aac" => (AudioCodec::Aac, "adts", false, &["aac"]),
        "ogg" => (AudioCodec::Opus, "ogg", false, &["ogg", "opus"]),
        "wav" => (AudioCodec::Aac, "wav", false, &["wav"]),
        "flac" => (AudioCodec::Flac, "flac", true, &["flac"]),
        _ => (AudioCodec::Aac, "ipod", true, &["m4a"]),
    };
    let file = audio::File {
        codec,
        muxer,
        cover,
    };
    (file, extensions)
}

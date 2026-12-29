use std::{process::ExitCode, str::FromStr};

use ciut_core::{
    Config, Error, Log,
    av::{AudioFormat, ConvertAudio, ConvertVideo, VideoCodec, VideoFormat},
    image::{self, Edit},
};

use crate::{av::parse_bitrate, files::Files, quality::Quality};

#[derive(clap::Args)]
pub struct Args {
    #[command(flatten)]
    files: Files,

    /// The new format: mp4, mkv, webm, mov, mp3, aac, opus, jpg, png, webp, or avif
    #[arg(short, long, value_name = "FORMAT")]
    to: Format,

    /// For a video format: h264, h265, or av1. Without it, a video that fits is copied
    #[arg(long)]
    codec: Option<VideoCodec>,

    /// For an audio format, such as 192k. Without it, audio that fits is copied
    #[arg(long, value_parser = parse_bitrate)]
    bitrate: Option<u32>,

    #[command(flatten)]
    quality: Quality,
}

#[derive(Clone, Copy)]
enum Format {
    Video(VideoFormat),
    Audio(AudioFormat),
    Image(image::Format),
}

impl FromStr for Format {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse()
            .map(Self::Video)
            .or_else(|_| text.parse().map(Self::Audio))
            .or_else(|_: &str| text.parse().map(Self::Image))
            .map_err(
                |_: &str| "expected mp4, mkv, webm, mov, mp3, aac, opus, jpg, png, webp, or avif",
            )
    }
}

pub fn run(args: Args, config: &Config, log: &Log) -> ExitCode {
    let (to, codec, bitrate) = (args.to, args.codec, args.bitrate);
    let mode = args.quality.mode();
    args.files.run(
        "convert",
        false,
        config,
        log,
        |input, destination| match to {
            Format::Video(_) | Format::Audio(_) if mode.is_some() => Err(Error::InvalidOptions(
                "--preset, --lossless, and --target are only for an image format".into(),
            )),
            Format::Video(_) | Format::Image(_) if bitrate.is_some() => Err(Error::InvalidOptions(
                "--bitrate is only for an audio format".into(),
            )),
            Format::Video(format) => ConvertVideo { format, codec }.job(input, destination),
            Format::Audio(_) | Format::Image(_) if codec.is_some() => Err(Error::InvalidOptions(
                "--codec is only for a video format".into(),
            )),
            Format::Image(format) => Edit {
                format: Some(format),
                mode: mode.unwrap_or(Edit::default().mode),
                ..Edit::default()
            }
            .job(input, destination),
            Format::Audio(format) => ConvertAudio { format, bitrate }.job(input, destination),
        },
    )
}

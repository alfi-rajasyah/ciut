use std::{process::ExitCode, str::FromStr};

use ciut_core::{
    Config, Error, Log,
    av::{AudioFormat, ConvertAudio, ConvertVideo, VideoCodec, VideoFormat},
};

use crate::{av::parse_bitrate, files::Files};

#[derive(clap::Args)]
pub struct Args {
    #[command(flatten)]
    files: Files,

    /// The new format: mp4, mkv, webm, mov, mp3, aac, or opus
    #[arg(short, long, value_name = "FORMAT")]
    to: Format,

    /// For a video format: h264, h265, or av1. Without it, a video that fits is copied
    #[arg(long)]
    codec: Option<VideoCodec>,

    /// For an audio format, such as 192k. Without it, audio that fits is copied
    #[arg(long, value_parser = parse_bitrate)]
    bitrate: Option<u32>,
}

#[derive(Clone, Copy)]
enum Format {
    Video(VideoFormat),
    Audio(AudioFormat),
}

impl FromStr for Format {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse()
            .map(Self::Video)
            .or_else(|_| text.parse().map(Self::Audio))
            .map_err(|_: &str| "expected mp4, mkv, webm, mov, mp3, aac, or opus")
    }
}

pub fn run(args: Args, config: &Config, log: &Log) -> ExitCode {
    let (to, codec, bitrate) = (args.to, args.codec, args.bitrate);
    args.files.run(
        "convert",
        false,
        config,
        log,
        |input, destination| match to {
            Format::Video(_) if bitrate.is_some() => Err(Error::InvalidOptions(
                "--bitrate is only for an audio format".into(),
            )),
            Format::Video(format) => ConvertVideo { format, codec }.job(input, destination),
            Format::Audio(_) if codec.is_some() => Err(Error::InvalidOptions(
                "--codec is only for a video format".into(),
            )),
            Format::Audio(format) => ConvertAudio { format, bitrate }.job(input, destination),
        },
    )
}

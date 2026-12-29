use std::process::ExitCode;

use ciut_core::{
    Config, Error, FileKind, Log, Mode, Preset,
    av::{CompressAudio, CompressVideo, VideoCodec},
    parse_size,
};

use crate::{av::parse_bitrate, files::Files};

#[derive(clap::Args)]
pub struct Args {
    #[command(flatten)]
    files: Files,

    /// light, balanced, or max
    #[arg(short, long)]
    preset: Option<Preset>,

    /// Lose nothing, for formats such as PNG and WebP
    #[arg(long, conflicts_with = "preset")]
    lossless: bool,

    /// Largest size of each result, such as 200KB or 2MB
    #[arg(
        short,
        long,
        value_name = "SIZE",
        value_parser = parse_size,
        conflicts_with_all = ["preset", "lossless"]
    )]
    target: Option<u64>,

    /// If the target size is not possible, save the smallest possible result
    #[arg(long, requires = "target")]
    keep_smallest: bool,

    /// Only for video: h264, h265, or av1
    #[arg(long)]
    codec: Option<VideoCodec>,

    /// Only for audio, such as 96k
    #[arg(
        long,
        value_parser = parse_bitrate,
        conflicts_with_all = ["preset", "lossless", "target", "codec"],
    )]
    bitrate: Option<u32>,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

pub fn run(args: Args, config: &Config, log: &Log) -> ExitCode {
    let mode = if let Some(bytes) = args.target {
        Mode::Target {
            bytes,
            keep_smallest: args.keep_smallest,
        }
    } else if args.lossless {
        Mode::Lossless
    } else {
        Mode::Preset(args.preset.unwrap_or(config.preset))
    };
    let (codec, bitrate) = (args.codec, args.bitrate);
    args.files.run(
        "compress",
        args.in_place,
        config,
        log,
        |input, destination| match FileKind::from_path(&input) {
            Some(FileKind::Video) if bitrate.is_none() => {
                CompressVideo { mode, codec }.job(input, destination)
            }
            Some(FileKind::Audio) if codec.is_none() => {
                CompressAudio { mode, bitrate }.job(input, destination)
            }
            _ if codec.is_some() => Err(Error::InvalidOptions("--codec is only for video".into())),
            _ if bitrate.is_some() => {
                Err(Error::InvalidOptions("--bitrate is only for audio".into()))
            }
            _ => ciut_core::compress(input, mode, destination),
        },
    )
}

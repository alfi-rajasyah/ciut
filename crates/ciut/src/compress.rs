use std::process::ExitCode;

use ciut_core::{
    Config, Error, FileKind, Log, Mode, Preset,
    av::{CompressAudio, CompressVideo, VideoCodec},
    pdf::{self, ImageSettings},
};

use crate::{av::parse_bitrate, files::Files, password::Passwords, quality::Quality};

#[derive(clap::Args)]
pub struct Args {
    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    size: Quality,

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

    /// Only for PDF: make images with more dots per inch smaller, instead of the value of the
    /// preset
    #[arg(long, conflicts_with_all = ["lossless", "target", "codec", "bitrate"])]
    dpi: Option<u16>,

    /// Only for PDF: JPEG quality of the images from 1 to 100, instead of the value of the preset
    #[arg(long, conflicts_with_all = ["lossless", "target", "codec", "bitrate"])]
    quality: Option<u8>,

    #[command(flatten)]
    passwords: Passwords,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

pub fn run(args: Args, config: &Config, log: &Log) -> ExitCode {
    let mode = args.size.mode().unwrap_or(config.preset.into());
    let (codec, bitrate) = (args.codec, args.bitrate);
    let images = (args.dpi.is_some() || args.quality.is_some()).then(|| {
        let preset = match mode {
            Mode::Preset(preset) => preset,
            _ => Preset::default(),
        };
        let mut images = ImageSettings::from(preset);
        images.dpi = args.dpi.unwrap_or(images.dpi);
        images.quality = args.quality.unwrap_or(images.quality);
        images
    });
    args.files.run(
        "compress",
        args.in_place,
        config,
        log,
        |input, destination| match FileKind::from_path(&input) {
            Some(FileKind::Video) if bitrate.is_none() && images.is_none() => {
                CompressVideo { mode, codec }.job(input, destination)
            }
            Some(FileKind::Audio) if codec.is_none() && images.is_none() => {
                CompressAudio { mode, bitrate }.job(input, destination)
            }
            _ if codec.is_some() => Err(Error::InvalidOptions("--codec is only for video".into())),
            _ if bitrate.is_some() => {
                Err(Error::InvalidOptions("--bitrate is only for audio".into()))
            }
            Some(FileKind::Pdf) => {
                let password = args.passwords.get(&input)?;
                let task = pdf::Compress {
                    mode,
                    images,
                    password,
                };
                Ok(task.job(input, destination))
            }
            _ if images.is_some() => Err(Error::InvalidOptions(
                "--dpi and --quality are only for PDF".into(),
            )),
            _ => ciut_core::compress(input, mode, destination),
        },
    )
}

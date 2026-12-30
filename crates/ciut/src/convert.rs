use std::{path::PathBuf, process::ExitCode, str::FromStr};

use ciut_core::{
    Config, Error, FileKind, Log,
    av::{AudioFormat, ConvertAudio, ConvertVideo, VideoCodec, VideoFormat},
    image::{self, Edit},
};

use crate::{av::parse_bitrate, files::Files, pdf::ConvertOptions, quality::Quality};

#[derive(clap::Args)]
pub struct Args {
    #[command(flatten)]
    files: Files,

    /// The new format: mp4, mkv, webm, mov, mp3, aac, opus, jpg, png, webp, avif, or pdf.
    /// All images together become one PDF, and each page of a PDF becomes an image
    #[arg(short, long, value_name = "FORMAT")]
    to: Format,

    /// For a video format: h264, h265, or av1. Without it, a video that fits is copied
    #[arg(long)]
    codec: Option<VideoCodec>,

    /// For an audio format, such as 192k. Without it, audio that fits is copied
    #[arg(long, value_parser = parse_bitrate)]
    bitrate: Option<u32>,

    #[command(flatten)]
    size: Quality,

    #[command(flatten)]
    pdf: ConvertOptions,
}

#[derive(Clone, Copy)]
enum Format {
    Video(VideoFormat),
    Audio(AudioFormat),
    Image(image::Format),
    /// One PDF from all images.
    Pdf,
}

impl FromStr for Format {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.eq_ignore_ascii_case("pdf") {
            return Ok(Self::Pdf);
        }
        text.parse()
            .map(Self::Video)
            .or_else(|_| text.parse().map(Self::Audio))
            .or_else(|_: &str| text.parse().map(Self::Image))
            .map_err(
                |_: &str| "expected mp4, mkv, webm, mov, mp3, aac, opus, jpg, png, webp, avif, or pdf",
            )
    }
}

pub fn run(args: Args, config: &Config, log: &Log) -> ExitCode {
    let mode = args.size.mode();
    let check = |from_pdf| {
        let problem = match args.to {
            Format::Video(_) | Format::Audio(_) | Format::Pdf if mode.is_some() => {
                "--preset, --lossless, and --target are only for an image format"
            }
            Format::Image(_) if mode.is_some() && from_pdf => {
                "use --dpi and --quality to convert from PDF"
            }
            Format::Video(_) | Format::Image(_) | Format::Pdf if args.bitrate.is_some() => {
                "--bitrate is only for an audio format"
            }
            Format::Audio(_) | Format::Image(_) | Format::Pdf if args.codec.is_some() => {
                "--codec is only for a video format"
            }
            _ => return args.pdf.check(from_pdf, matches!(args.to, Format::Pdf)),
        };
        Err(Error::InvalidOptions(problem.into()))
    };
    if matches!(args.to, Format::Pdf) {
        return args
            .files
            .run_together("convert", config, log, |inputs, destination| {
                check(false)?;
                args.pdf.images_to_pdf(inputs, destination)
            });
    }
    let job = |input: PathBuf, destination| {
        let from_pdf = FileKind::from_path(&input) == Some(FileKind::Pdf);
        check(from_pdf)?;
        match args.to {
            Format::Video(format) => {
                let codec = args.codec;
                ConvertVideo { format, codec }.job(input, destination)
            }
            Format::Audio(format) => {
                let bitrate = args.bitrate;
                ConvertAudio { format, bitrate }.job(input, destination)
            }
            Format::Image(format) if from_pdf => args.pdf.pdf_to_images(input, format, destination),
            Format::Image(format) => Edit {
                format: Some(format),
                mode: mode.unwrap_or(Edit::default().mode),
                ..Edit::default()
            }
            .job(input, destination),
            Format::Pdf => Err(Error::Unsupported),
        }
    };
    args.files.run("convert", false, config, log, job)
}

//! Commands for video and audio.

use std::{process::ExitCode, time::Duration};

use ciut_core::{
    Config, Log,
    av::{AudioFormat, ConvertAudio, TimeRange, ToGif, Trim, parse_time},
};

use crate::{exit, files::Files};

#[derive(clap::Args)]
pub struct TrimArgs {
    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    range: Range,

    /// Copy the video without loss. Much faster, but it can start a few seconds too early
    #[arg(long)]
    fast: bool,
}

#[derive(clap::Args)]
pub struct GifArgs {
    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    range: Range,

    /// Width in pixels. A smaller video keeps its size
    #[arg(long, value_name = "PIXELS", default_value_t = ToGif::default().width)]
    width: u32,

    /// Frames per second, at most 50
    #[arg(long, default_value_t = ToGif::default().fps)]
    fps: u32,
}

#[derive(clap::Args)]
pub struct AudioArgs {
    #[command(flatten)]
    files: Files,

    /// mp3, aac, or opus
    #[arg(short, long, default_value = "mp3")]
    format: AudioFormat,

    /// Such as 192k. Without it, audio in the right format is copied without loss
    #[arg(long, value_parser = parse_bitrate)]
    bitrate: Option<u32>,
}

#[derive(clap::Args)]
struct Range {
    /// Where to start, such as 90, 1:30, or 01:02:03.5
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    from: Option<Duration>,

    /// Where to end
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    to: Option<Duration>,
}

impl From<Range> for TimeRange {
    fn from(range: Range) -> Self {
        Self {
            start: range.from.unwrap_or_default(),
            end: range.to,
        }
    }
}

pub fn trim(args: TrimArgs, config: &Config, log: &Log) -> ExitCode {
    if args.range.from.is_none() && args.range.to.is_none() {
        eprintln!("ciut: trim needs --from, --to, or both");
        return ExitCode::from(exit::INVALID_ARGUMENTS);
    }
    let task = Trim {
        range: args.range.into(),
        fast: args.fast,
    };
    args.files
        .run("trim", false, config, log, |input, destination| {
            task.job(input, destination)
        })
}

pub fn gif(args: GifArgs, config: &Config, log: &Log) -> ExitCode {
    let task = ToGif {
        range: args.range.into(),
        width: args.width,
        fps: args.fps,
    };
    args.files
        .run("gif", false, config, log, |input, destination| {
            task.job(input, destination)
        })
}

pub fn audio(args: AudioArgs, config: &Config, log: &Log) -> ExitCode {
    let task = ConvertAudio {
        format: args.format,
        bitrate: args.bitrate,
    };
    args.files
        .run("audio", false, config, log, |input, destination| {
            task.job(input, destination)
        })
}

/// Reads a bitrate such as `192k` or `192`, in kilobits per second.
pub fn parse_bitrate(text: &str) -> Result<u32, &'static str> {
    let number = text.trim_end_matches(['k', 'K']);
    match number.parse() {
        Ok(kilobits @ 8..=512) => Ok(kilobits * 1000),
        _ => Err("expected a bitrate from 8k to 512k"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bitrates() {
        assert_eq!(parse_bitrate("192k"), Ok(192_000));
        assert_eq!(parse_bitrate("64"), Ok(64_000));
        for bad in ["", "k", "7k", "192000", "-64k", "1.5k"] {
            assert!(parse_bitrate(bad).is_err(), "{bad}");
        }
    }
}

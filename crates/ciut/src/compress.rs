use std::process::ExitCode;

use ciut_core::{Config, Log, Mode, Preset, parse_size};

use crate::files::Files;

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
    args.files.run(
        "compress",
        args.in_place,
        config,
        log,
        |input, destination| ciut_core::compress(input, mode, destination),
    )
}

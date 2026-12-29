use std::process::ExitCode;

use ciut_core::{Config, Log, Preset};

use crate::files::Files;

#[derive(clap::Args)]
pub struct Args {
    #[command(flatten)]
    files: Files,

    /// light, balanced, or max
    #[arg(short, long)]
    preset: Option<Preset>,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

pub fn run(args: Args, config: &Config, log: &Log) -> ExitCode {
    let preset = args.preset.unwrap_or(config.preset);
    args.files.run(
        "compress",
        args.in_place,
        config,
        log,
        |input, destination| ciut_core::compress(input, preset, destination),
    )
}

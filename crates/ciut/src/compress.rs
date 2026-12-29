use std::{collections::HashSet, fs, num::NonZeroUsize, path::PathBuf, process::ExitCode};

use ciut_core::{Config, Destination, Log, Preset};
use serde_json::Map;

use crate::{
    exit,
    run::{self, Interrupt, Item, Options},
};

#[derive(clap::Args)]
pub struct Args {
    #[arg(required = true, value_name = "FILE")]
    files: Vec<PathBuf>,

    /// light, balanced, or max
    #[arg(short, long)]
    preset: Option<Preset>,

    /// Save the results in this folder
    #[arg(long, value_name = "FOLDER")]
    out: Option<PathBuf>,

    /// Save the result as this file, only for a single input
    #[arg(short, long, value_name = "FILE", conflicts_with = "out")]
    output: Option<PathBuf>,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,

    /// Number of files to process at the same time
    #[arg(short, long, value_name = "N")]
    jobs: Option<NonZeroUsize>,

    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

pub fn run(args: Args, config: &Config, log: &Log) -> ExitCode {
    let files = without_duplicates(args.files);
    let destination = if args.in_place {
        Destination::InPlace
    } else if let Some(file) = args.output {
        if files.len() > 1 {
            eprintln!("ciut: --output needs a single input file, use --out for a folder");
            return ExitCode::from(exit::INVALID_ARGUMENTS);
        }
        Destination::File(file)
    } else if let Some(folder) = args.out.or_else(|| config.output_dir.clone()) {
        Destination::Folder(folder)
    } else {
        Destination::BesideInput
    };
    let preset = args.preset.unwrap_or(config.preset);

    let items = files
        .into_iter()
        .map(|input| Item {
            label: input.to_string_lossy().into_owned(),
            json: Map::from_iter([("input".into(), input.to_string_lossy().into())]),
            job: ciut_core::compress(input, preset, destination.clone()),
        })
        .collect();
    let options = Options {
        action: "compress",
        workers: args.jobs.unwrap_or(config.workers()),
        json: args.json,
    };
    run::run(items, &options, Interrupt::listen(), log)
}

/// Processing one file twice would waste time, and lose quality with `--in-place`.
fn without_duplicates(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    files
        .into_iter()
        .filter(|file| seen.insert(fs::canonicalize(file).unwrap_or_else(|_| file.clone())))
        .collect()
}

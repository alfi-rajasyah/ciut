//! The arguments that all commands for files share.

use std::{collections::HashSet, fs, num::NonZeroUsize, path::PathBuf, process::ExitCode};

use ciut_core::{Config, Destination, Error, Job, Log};
use serde_json::Map;

use crate::{
    exit,
    run::{self, Interrupt, Item, Options},
};

#[derive(clap::Args)]
pub struct Files {
    #[arg(required = true, value_name = "FILE")]
    files: Vec<PathBuf>,

    /// Save the results in this folder
    #[arg(long, value_name = "FOLDER")]
    out: Option<PathBuf>,

    /// Save the result as this file, only for a single result
    #[arg(short, long, value_name = "FILE", conflicts_with = "out")]
    output: Option<PathBuf>,

    /// Number of files to process at the same time
    #[arg(short, long, value_name = "N")]
    jobs: Option<NonZeroUsize>,

    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Files {
    pub fn has_destination(&self) -> bool {
        self.out.is_some() || self.output.is_some()
    }

    /// Makes one result from all files.
    pub fn run_together(
        self,
        action: &'static str,
        config: &Config,
        log: &Log,
        job: impl FnOnce(Vec<PathBuf>, Destination) -> Result<Job, Error>,
    ) -> ExitCode {
        let destination = destination(self.output, self.out, config);
        run_together(action, self.files, self.json, config, log, |files| {
            job(files, destination)
        })
    }

    /// The files, and whether to print JSON. For commands that save nothing.
    pub fn inputs(self) -> (Vec<PathBuf>, bool) {
        (without_duplicates(self.files), self.json)
    }

    /// Runs one job for each file. `action` is the name of the command in the log.
    pub fn run(
        self,
        action: &'static str,
        in_place: bool,
        config: &Config,
        log: &Log,
        job: impl Fn(PathBuf, Destination) -> Result<Job, Error>,
    ) -> ExitCode {
        let files = without_duplicates(self.files);
        let destination = if in_place {
            Destination::InPlace
        } else if self.output.is_some() && files.len() > 1 {
            eprintln!("ciut: --output needs a single input file, use --out for a folder");
            return ExitCode::from(exit::INVALID_ARGUMENTS);
        } else {
            destination(self.output, self.out, config)
        };
        let items = files
            .into_iter()
            .map(|input| Item {
                label: input.to_string_lossy().into_owned(),
                json: Map::from_iter([("input".into(), input.to_string_lossy().into())]),
                job: job(input, destination.clone()),
            })
            .collect();
        let options = Options {
            action,
            workers: self.jobs.unwrap_or(config.workers()),
            json: self.json,
        };
        run::run(items, &options, Interrupt::listen(), log)
    }
}

/// Runs one job for all files, in their order. `action` is the name of the command in the log.
pub fn run_together(
    action: &'static str,
    files: Vec<PathBuf>,
    json: bool,
    config: &Config,
    log: &Log,
    job: impl FnOnce(Vec<PathBuf>) -> Result<Job, Error>,
) -> ExitCode {
    let inputs: Vec<_> = files.iter().map(|file| file.to_string_lossy()).collect();
    let item = Item {
        label: match inputs.as_slice() {
            [input] => input.to_string(),
            inputs => format!("{} files", inputs.len()),
        },
        json: Map::from_iter([("inputs".into(), inputs.into())]),
        job: job(files),
    };
    let options = Options {
        action,
        workers: config.workers(),
        json,
    };
    run::run(vec![item], &options, Interrupt::listen(), log)
}

/// Where to save, from the values of `--output` and `--out`.
pub fn destination(file: Option<PathBuf>, folder: Option<PathBuf>, config: &Config) -> Destination {
    if let Some(file) = file {
        Destination::File(file)
    } else if let Some(folder) = folder.or_else(|| config.output_dir.clone()) {
        Destination::Folder(folder)
    } else {
        Destination::BesideInput
    }
}

/// Processing one file twice would waste time, and lose quality with `--in-place`.
fn without_duplicates(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    files
        .into_iter()
        .filter(|file| seen.insert(fs::canonicalize(file).unwrap_or_else(|_| file.clone())))
        .collect()
}

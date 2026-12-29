//! Commands for PDFs.

use std::{path::PathBuf, process::ExitCode, str::FromStr};

use ciut_core::{
    Config, Destination, Error, Log,
    pdf::{Edit, Merge, Organize, PageRange, Pages, Split, SplitBy},
};
use clap::ArgGroup;
use serde_json::Map;

use crate::{
    files::{Files, destination},
    password::Passwords,
    run::{self, Interrupt, Item, Options},
};

#[derive(clap::Args)]
pub struct MergeArgs {
    /// The PDFs, in the order of the result
    #[arg(required = true, num_args = 2.., value_name = "FILE")]
    files: Vec<PathBuf>,

    /// Save the result in this folder
    #[arg(long, value_name = "FOLDER")]
    out: Option<PathBuf>,

    /// Save the result as this file
    #[arg(short, long, value_name = "FILE", conflicts_with = "out")]
    output: Option<PathBuf>,

    /// Print the result as JSON
    #[arg(long)]
    json: bool,

    #[command(flatten)]
    passwords: Passwords,
}

#[derive(clap::Args)]
#[command(group = ArgGroup::new("by").required(true))]
pub struct SplitArgs {
    /// Save files with this many pages
    #[arg(long, value_name = "N", group = "by", value_parser = clap::value_parser!(u32).range(1..))]
    every: Option<u32>,

    /// Save one file for each range, such as 1-3,8,10-
    #[arg(long, value_name = "PAGES", group = "by", allow_hyphen_values = true)]
    pages: Option<Pages>,

    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    passwords: Passwords,
}

#[derive(clap::Args)]
#[command(group = ArgGroup::new("edit").required(true).multiple(true))]
pub struct PagesArgs {
    /// Delete these pages, such as 2,5-7
    #[arg(
        long,
        value_name = "PAGES",
        group = "edit",
        allow_hyphen_values = true,
        conflicts_with = "keep"
    )]
    delete: Option<Pages>,

    /// Keep only these pages, in this order, such as 3,1-2
    #[arg(long, value_name = "PAGES", group = "edit", allow_hyphen_values = true)]
    keep: Option<Pages>,

    /// Turn all pages clockwise with 90, 180, or 270, or only some with 90:1-3. Page numbers are
    /// those of the original. Can be used more than once
    #[arg(
        long,
        value_name = "DEGREES[:PAGES]",
        group = "edit",
        allow_hyphen_values = true
    )]
    rotate: Vec<Rotation>,

    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    passwords: Passwords,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

#[derive(Clone)]
struct Rotation(Pages, i32);

impl FromStr for Rotation {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let (degrees, pages) = match text.split_once(':') {
            Some((degrees, pages)) => (degrees, pages.parse()?),
            None => (text, Pages(vec![PageRange { from: 1, to: None }])),
        };
        match degrees.trim().parse() {
            Ok(degrees) if degrees % 90 == 0 => Ok(Self(pages, degrees)),
            _ => Err(Error::InvalidOptions(
                "the angle must be a multiple of 90".into(),
            )),
        }
    }
}

pub fn merge(args: MergeArgs, config: &Config, log: &Log) -> ExitCode {
    let inputs: Vec<_> = args
        .files
        .iter()
        .map(|file| file.to_string_lossy())
        .collect();
    let item = Item {
        label: format!("{} files", inputs.len()),
        json: Map::from_iter([("inputs".into(), inputs.into())]),
        job: args
            .files
            .iter()
            .map(|file| args.passwords.get(file))
            .collect::<Result<_, _>>()
            .map(|passwords| {
                let destination = destination(args.output, args.out, config);
                Merge { passwords }.job(args.files, destination)
            }),
    };
    let options = Options {
        action: "merge",
        workers: config.workers(),
        json: args.json,
    };
    run::run(vec![item], &options, Interrupt::listen(), log)
}

pub fn split(args: SplitArgs, config: &Config, log: &Log) -> ExitCode {
    let by = match (args.every, args.pages) {
        (Some(pages), _) => SplitBy::Every(pages),
        (None, pages) => SplitBy::Ranges(pages.unwrap_or_default()),
    };
    let one_result = matches!(&by, SplitBy::Ranges(pages) if pages.0.len() == 1);
    args.files
        .run("split", false, config, log, |input, destination| {
            if !one_result && matches!(destination, Destination::File(_)) {
                return Err(Error::InvalidOptions(
                    "--output is only for one range, use --out for a folder".into(),
                ));
            }
            let password = args.passwords.get(&input)?;
            let by = by.clone();
            Ok(Split { by, password }.job(input, destination))
        })
}

pub fn pages(args: PagesArgs, config: &Config, log: &Log) -> ExitCode {
    let rotate = args
        .rotate
        .into_iter()
        .map(|Rotation(pages, by)| Edit::Rotate(pages, by));
    let edits: Vec<Edit> = rotate
        .chain(args.delete.map(Edit::Delete))
        .chain(args.keep.map(Edit::Keep))
        .collect();
    args.files
        .run("pages", args.in_place, config, log, |input, destination| {
            let password = args.passwords.get(&input)?;
            let edits = edits.clone();
            Ok(Organize { edits, password }.job(input, destination))
        })
}

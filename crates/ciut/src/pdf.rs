//! Commands for PDFs.

use std::{path::PathBuf, process::ExitCode, str::FromStr};

use ciut_core::{
    Config, Destination, Error, FileKind, Job, Log,
    image::Format,
    pdf::{
        Edit, EditMetadata, FromImages, Merge, Metadata, Organize, Orientation, PageRange, Pages,
        Paper, Protect, Split, SplitBy, ToImages, Unlock,
    },
};
use clap::ArgGroup;
use serde_json::{Map, json};

use crate::{
    exit,
    files::{self, Files, destination},
    password::Passwords,
    run::{error_json, print_line, printable},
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
    files::run_together("merge", args.files, args.json, config, log, |files| {
        let passwords = files.iter().map(|file| args.passwords.get(file));
        let passwords = passwords.collect::<Result<_, _>>()?;
        let destination = destination(args.output, args.out, config);
        Ok(Merge { passwords }.job(files, destination))
    })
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

#[derive(clap::Args)]
pub struct LockArgs {
    /// Do not allow printing
    #[arg(long)]
    no_print: bool,

    /// Do not allow copying text and images
    #[arg(long)]
    no_copy: bool,

    /// Also ask for an owner password, which opens the PDF without these limits
    #[arg(long)]
    owner_password: bool,

    #[command(flatten)]
    files: Files,

    /// Read passwords from standard input, one on each line: the new password, the owner password
    /// if you use it, then the present passwords of PDFs that have one
    #[arg(long)]
    password_stdin: bool,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

#[derive(clap::Args)]
pub struct UnlockArgs {
    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    passwords: Passwords,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

#[derive(clap::Args)]
#[command(group = ArgGroup::new("change").multiple(true))]
pub struct MetadataArgs {
    /// Set the title, or remove it with ""
    #[arg(long, value_name = "TEXT", group = "change")]
    title: Option<String>,

    /// Set the author, or remove it with ""
    #[arg(long, value_name = "TEXT", group = "change")]
    author: Option<String>,

    /// Set the subject, or remove it with ""
    #[arg(long, value_name = "TEXT", group = "change")]
    subject: Option<String>,

    /// Set the keywords, or remove them with ""
    #[arg(long, value_name = "TEXT", group = "change")]
    keywords: Option<String>,

    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    passwords: Passwords,

    /// Replace the original files
    #[arg(long, requires = "change", conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

pub fn lock(args: LockArgs, config: &Config, log: &Log) -> ExitCode {
    let passwords = Passwords::new(args.password_stdin);
    let new = passwords.choose("New password").and_then(|password| {
        let owner = args
            .owner_password
            .then(|| passwords.choose("Owner password"));
        Ok((password, owner.transpose()?))
    });
    let (password, owner_password) = match new {
        Ok(new) => new,
        Err(error) => {
            eprintln!("ciut: {error}");
            return ExitCode::from(exit::INVALID_ARGUMENTS);
        }
    };
    args.files
        .run("lock", args.in_place, config, log, |input, destination| {
            let task = Protect {
                password: password.clone(),
                owner_password: owner_password.clone(),
                allow_print: !args.no_print,
                allow_copy: !args.no_copy,
                current: passwords.get_to_change(&input)?,
            };
            Ok(task.job(input, destination))
        })
}

pub fn unlock(args: UnlockArgs, config: &Config, log: &Log) -> ExitCode {
    args.files.run(
        "unlock",
        args.in_place,
        config,
        log,
        |input, destination| {
            let password = args
                .passwords
                .get_to_change(&input)?
                .ok_or_else(|| Error::InvalidOptions("the PDF has no password".into()))?;
            Ok(Unlock { password }.job(input, destination))
        },
    )
}

pub fn metadata(args: MetadataArgs, config: &Config, log: &Log) -> ExitCode {
    let change = EditMetadata {
        title: args.title,
        author: args.author,
        subject: args.subject,
        keywords: args.keywords,
        password: None,
    };
    let texts = [
        &change.title,
        &change.author,
        &change.subject,
        &change.keywords,
    ];
    if texts.iter().all(|text| text.is_none()) {
        return show_metadata(args.files, &args.passwords);
    }
    args.files.run(
        "metadata",
        args.in_place,
        config,
        log,
        |input, destination| {
            let password = args.passwords.get(&input)?;
            let change = change.clone();
            Ok(EditMetadata { password, ..change }.job(input, destination))
        },
    )
}

/// The options of `ciut convert` for PDFs.
#[derive(clap::Args)]
pub struct ConvertOptions {
    /// From PDF: only these pages, such as 1-3,8,10-
    #[arg(long, value_name = "PAGES", allow_hyphen_values = true)]
    pages: Option<Pages>,

    /// From PDF: dots per inch of the images, 150 if not set
    #[arg(long)]
    dpi: Option<u16>,

    /// From PDF: JPG quality from 1 to 100, 85 if not set
    #[arg(long)]
    quality: Option<u8>,

    #[command(flatten)]
    passwords: Passwords,

    /// To PDF: a3, a4, a5, letter, legal, or image for pages as large as each image. a4 if not
    /// set
    #[arg(long, value_parser = parse_paper)]
    paper: Option<Paper>,

    /// To PDF: portrait or landscape. Without it, each page fits its image
    #[arg(long, value_parser = parse_orientation)]
    orientation: Option<Orientation>,

    /// To PDF: empty space on each side in millimeters
    #[arg(long, value_name = "MM")]
    margin: Option<f64>,
}

fn parse_paper(text: &str) -> Result<Paper, &'static str> {
    Ok(match text.to_ascii_lowercase().as_str() {
        "image" => Paper::Image,
        "a3" => Paper::A3,
        "a4" => Paper::A4,
        "a5" => Paper::A5,
        "letter" => Paper::Letter,
        "legal" => Paper::Legal,
        _ => return Err("expected a3, a4, a5, letter, legal, or image"),
    })
}

fn parse_orientation(text: &str) -> Result<Orientation, &'static str> {
    Ok(match text.to_ascii_lowercase().as_str() {
        "portrait" => Orientation::Portrait,
        "landscape" => Orientation::Landscape,
        _ => return Err("expected portrait or landscape"),
    })
}

impl ConvertOptions {
    /// Fails if there is an option that does not fit the conversion.
    pub fn check(&self, from_pdf: bool, to_pdf: bool) -> Result<(), Error> {
        let from = self.pages.is_some() || self.dpi.is_some() || self.quality.is_some();
        let to = self.paper.is_some() || self.orientation.is_some() || self.margin.is_some();
        if from && !from_pdf {
            return Err(Error::InvalidOptions(
                "--pages, --dpi, and --quality are only to convert from PDF".into(),
            ));
        }
        if to && !to_pdf {
            return Err(Error::InvalidOptions(
                "--paper, --orientation, and --margin are only to convert to PDF".into(),
            ));
        }
        Ok(())
    }

    pub fn pdf_to_images(
        &self,
        input: PathBuf,
        format: Format,
        destination: Destination,
    ) -> Result<Job, Error> {
        let one_page = self.pages.as_ref().is_some_and(
            |pages| matches!(pages.0.as_slice(), [page] if page.to == Some(page.from)),
        );
        if !one_page && matches!(destination, Destination::File(_)) {
            return Err(Error::InvalidOptions(
                "--output needs a single page with --pages, use --out for a folder".into(),
            ));
        }
        let default = ToImages::default();
        let task = ToImages {
            pages: self.pages.clone(),
            dpi: self.dpi.unwrap_or(default.dpi),
            format,
            quality: self.quality.unwrap_or(default.quality),
            password: self.passwords.get(&input)?,
        };
        Ok(task.job(input, destination))
    }

    pub fn images_to_pdf(
        &self,
        inputs: Vec<PathBuf>,
        destination: Destination,
    ) -> Result<Job, Error> {
        if inputs
            .iter()
            .any(|input| FileKind::from_path(input) != Some(FileKind::Image))
        {
            return Err(Error::InvalidOptions(
                "only images can be converted to PDF".into(),
            ));
        }
        let task = FromImages {
            paper: self.paper.unwrap_or_default(),
            orientation: self.orientation.unwrap_or_default(),
            margin: self.margin.unwrap_or_default(),
        };
        Ok(task.job(inputs, destination))
    }
}

fn show_metadata(files: Files, passwords: &Passwords) -> ExitCode {
    if files.has_destination() {
        eprintln!("ciut: choose what to change, such as with --title");
        return ExitCode::from(exit::INVALID_ARGUMENTS);
    }
    let (files, as_json) = files.inputs();
    let mut failures = 0;
    let mut results = Vec::new();
    for file in &files {
        let name = file.to_string_lossy();
        let result = passwords
            .get(file)
            .and_then(|password| Metadata::read(file, password.as_ref()));
        let mut value = json!({ "input": name });
        match result {
            Ok(metadata) => {
                let mut texts = Map::new();
                if !as_json {
                    print_line(&format!("{}:", printable(&name)));
                }
                for (key, text) in [
                    ("title", metadata.title),
                    ("author", metadata.author),
                    ("subject", metadata.subject),
                    ("keywords", metadata.keywords),
                    ("creator", metadata.creator),
                    ("producer", metadata.producer),
                    ("created", metadata.created),
                    ("modified", metadata.modified),
                ] {
                    let Some(text) = text else { continue };
                    if !as_json {
                        print_line(&format!("  {:<10}{}", format!("{key}:"), printable(&text)));
                    }
                    texts.insert(key.into(), text.into());
                }
                if texts.is_empty() && !as_json {
                    print_line("  no metadata");
                }
                value["status"] = "done".into();
                value["metadata"] = texts.into();
            }
            Err(error) => {
                failures += 1;
                if !as_json {
                    eprintln!("{}: {error}", printable(&name));
                }
                value["status"] = "failed".into();
                value["error"] = error_json(&error);
            }
        }
        results.push(value);
    }
    if as_json {
        print_line(&json!({ "files": results }).to_string());
    }
    ExitCode::from(match failures {
        0 => 0,
        _ if failures < files.len() => exit::PARTLY_FAILED,
        _ => exit::FAILED,
    })
}

//! Commands for images.

use std::process::ExitCode;

use ciut_core::{
    Config, FileKind, Log,
    image::{Crop, Edit, Format, Resize, Rotate},
    pdf::StripMetadata,
};

use crate::{files::Files, password::Passwords, quality::Quality};

#[derive(clap::Args)]
pub struct ResizeArgs {
    /// 50%, 1920 for the longest side, 800x or x600 to keep the ratio, or exactly 800x600
    #[arg(long, value_name = "SIZE")]
    to: Resize,

    #[command(flatten)]
    save: Save,
}

#[derive(clap::Args)]
pub struct CropArgs {
    /// A ratio such as 16:9, a centered 800x600, or 800x600+20+10 to start 20 pixels from the
    /// left and 10 from the top
    #[arg(long, value_name = "SIZE")]
    to: Crop,

    #[command(flatten)]
    save: Save,
}

#[derive(clap::Args)]
pub struct RotateArgs {
    /// Clockwise: 90, 180, or 270
    #[arg(long, value_name = "DEGREES", allow_hyphen_values = true)]
    by: Rotate,

    #[command(flatten)]
    save: Save,
}

#[derive(clap::Args)]
pub struct StripArgs {
    #[command(flatten)]
    files: Files,

    #[command(flatten)]
    passwords: Passwords,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output"])]
    in_place: bool,
}

/// How to save the changed pixels.
#[derive(clap::Args)]
struct Save {
    #[command(flatten)]
    files: Files,

    /// Save as jpg, png, webp, or avif
    #[arg(short, long)]
    format: Option<Format>,

    /// Also remove metadata, such as the GPS position
    #[arg(long)]
    strip: bool,

    #[command(flatten)]
    quality: Quality,

    /// Replace the original files
    #[arg(long, conflicts_with_all = ["out", "output", "format"])]
    in_place: bool,
}

pub fn resize(args: ResizeArgs, config: &Config, log: &Log) -> ExitCode {
    let edit = Edit {
        resize: Some(args.to),
        ..Edit::default()
    };
    args.save.run("resize", edit, config, log)
}

pub fn crop(args: CropArgs, config: &Config, log: &Log) -> ExitCode {
    let edit = Edit {
        crop: Some(args.to),
        ..Edit::default()
    };
    args.save.run("crop", edit, config, log)
}

pub fn rotate(args: RotateArgs, config: &Config, log: &Log) -> ExitCode {
    let edit = Edit {
        rotate: Some(args.by),
        ..Edit::default()
    };
    args.save.run("rotate", edit, config, log)
}

pub fn strip(args: StripArgs, config: &Config, log: &Log) -> ExitCode {
    let edit = Edit {
        strip_metadata: true,
        ..Edit::default()
    };
    args.files
        .run("strip", args.in_place, config, log, |input, destination| {
            if FileKind::from_path(&input) == Some(FileKind::Pdf) {
                let password = args.passwords.get(&input)?;
                return Ok(StripMetadata { password }.job(input, destination));
            }
            edit.job(input, destination)
        })
}

impl Save {
    fn run(self, action: &'static str, edit: Edit, config: &Config, log: &Log) -> ExitCode {
        let edit = Edit {
            strip_metadata: self.strip,
            format: self.format,
            mode: self.quality.mode().unwrap_or(edit.mode),
            ..edit
        };
        self.files
            .run(action, self.in_place, config, log, |input, destination| {
                edit.job(input, destination)
            })
    }
}

mod av;
mod compress;
mod convert;
mod doctor;
mod download;
mod files;
mod image;
mod password;
mod pdf;
mod quality;
mod run;
mod serve;

use std::{panic, process::ExitCode, sync::Arc, thread};

use ciut_core::{Config, ConfigError, Log, LogValue};
use clap::{Parser, Subcommand};

/// Exit codes for scripts. clap uses 2 for invalid arguments too.
mod exit {
    pub const PARTLY_FAILED: u8 = 1;
    pub const INVALID_ARGUMENTS: u8 = 2;
    pub const ENGINE_MISSING: u8 = 3;
    pub const FAILED: u8 = 4;
}

/// Shrink your files. Keep them yours.
///
/// Run without arguments to open the terminal UI.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Make PDFs, images, videos, and audio files smaller.
    Compress(compress::Args),
    /// Change the format of images, video, and audio files, or convert from and to PDF.
    Convert(convert::Args),
    /// Change the size of images.
    Resize(image::ResizeArgs),
    /// Cut images to a ratio or a size.
    Crop(image::CropArgs),
    /// Turn images.
    Rotate(image::RotateArgs),
    /// Remove metadata from images and PDFs, such as the GPS position. The pixels do not change.
    Strip(image::StripArgs),
    /// Join PDFs into one.
    Merge(pdf::MergeArgs),
    /// Make several PDFs from one.
    Split(pdf::SplitArgs),
    /// Delete, extract, reorder, or rotate pages of PDFs.
    Pages(pdf::PagesArgs),
    /// Add a password to PDFs, or change it.
    Lock(pdf::LockArgs),
    /// Remove the password of PDFs. You need to know it.
    Unlock(pdf::UnlockArgs),
    /// Show or change the title, author, subject, and keywords of PDFs.
    Metadata(pdf::MetadataArgs),
    /// Save the part of a video or audio file between two times.
    Trim(av::TrimArgs),
    /// Make an animated GIF from a video.
    Gif(av::GifArgs),
    /// Save the sound of a video, or convert an audio file.
    Audio(av::AudioArgs),
    /// Save video or audio from a web page. Uses your yt-dlp and FFmpeg.
    Download(download::Args),
    /// Open Ciut as a web page on this computer.
    Serve(serve::Args),
    /// Check the optional programs, or create a report for a bug.
    Doctor(doctor::Args),
}

fn main() -> ExitCode {
    // The Windows shells do not expand patterns such as *.jpg.
    let cli = Cli::parse_from(wild::args_os());
    let log = Arc::new(Log::open());
    log_panics(Arc::clone(&log));
    log.event(
        "start",
        &[
            ("version", LogValue::Text(env!("CARGO_PKG_VERSION"))),
            ("os", LogValue::Text(std::env::consts::OS)),
            ("arch", LogValue::Text(std::env::consts::ARCH)),
        ],
    );

    run(cli.command, log).unwrap_or_else(|error| {
        eprintln!("ciut: {error}");
        ExitCode::from(exit::INVALID_ARGUMENTS)
    })
}

fn run(command: Option<Command>, log: Arc<Log>) -> Result<ExitCode, ConfigError> {
    let config = Config::load();
    Ok(match command {
        Some(Command::Compress(args)) => compress::run(args, &config?, &log),
        Some(Command::Convert(args)) => convert::run(args, &config?, &log),
        Some(Command::Resize(args)) => image::resize(args, &config?, &log),
        Some(Command::Crop(args)) => image::crop(args, &config?, &log),
        Some(Command::Rotate(args)) => image::rotate(args, &config?, &log),
        Some(Command::Strip(args)) => image::strip(args, &config?, &log),
        Some(Command::Merge(args)) => pdf::merge(args, &config?, &log),
        Some(Command::Split(args)) => pdf::split(args, &config?, &log),
        Some(Command::Pages(args)) => pdf::pages(args, &config?, &log),
        Some(Command::Lock(args)) => pdf::lock(args, &config?, &log),
        Some(Command::Unlock(args)) => pdf::unlock(args, &config?, &log),
        Some(Command::Metadata(args)) => pdf::metadata(args, &config?, &log),
        Some(Command::Trim(args)) => av::trim(args, &config?, &log),
        Some(Command::Gif(args)) => av::gif(args, &config?, &log),
        Some(Command::Audio(args)) => av::audio(args, &config?, &log),
        Some(Command::Download(args)) => download::run(args, &config?, &log),
        Some(Command::Serve(args)) => serve::run(args, &config?, &log),
        // Must work with an invalid configuration, to help with exactly that.
        Some(Command::Doctor(args)) => doctor::run(args, &config, &log),
        None => match ciut_tui::run(config?, log) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ciut: {error}");
                ExitCode::from(exit::FAILED)
            }
        },
    })
}

/// Logs every panic. A panic in a job becomes an error of that job, so its message would only
/// disturb the screen.
fn log_panics(log: Arc<Log>) {
    let default = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        log.panic(info.location());
        if thread::current().name() == Some("main") {
            default(info);
        }
    }));
}

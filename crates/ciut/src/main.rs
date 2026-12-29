mod compress;

use std::{panic, process::ExitCode, sync::Arc, thread};

use ciut_core::{Config, Log, LogValue};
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
    /// Make files smaller. Supports JPG, PNG, WebP, and AVIF.
    Compress(compress::Args),
}

fn main() -> ExitCode {
    // The Windows shells do not expand patterns such as *.jpg.
    let cli = Cli::parse_from(wild::args_os());
    let config = match Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("ciut: {error}");
            return ExitCode::from(exit::INVALID_ARGUMENTS);
        }
    };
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

    match cli.command {
        Some(Command::Compress(args)) => compress::run(args, &config, &log),
        None => match ciut_tui::run(&config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ciut: {error}");
                ExitCode::from(exit::FAILED)
            }
        },
    }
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

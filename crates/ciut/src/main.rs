use std::process::ExitCode;

use clap::Parser;

/// Shrink your files. Keep them yours.
///
/// Run without arguments to open the terminal UI.
#[derive(Parser)]
#[command(version)]
struct Cli {}

fn main() -> ExitCode {
    // clap exits with code 2 on invalid arguments, which is Ciut's code for them too.
    let Cli {} = Cli::parse();
    match ciut_tui::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ciut: {error}");
            ExitCode::from(4)
        }
    }
}

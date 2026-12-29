use std::{
    env,
    fmt::Write as _,
    fs::File,
    io::{self, IsTerminal, Write as _},
    process::{Command, ExitCode},
};

use ciut_core::{Config, ConfigError, Log, ToolCheck, ToolState, check_tools};
use serde_json::json;

use crate::exit;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const RECENT_PROBLEMS: usize = 20;

#[derive(clap::Args)]
pub struct Args {
    /// Print the result as JSON
    #[arg(long, conflicts_with = "report")]
    json: bool,

    /// Show a report for a bug report on GitHub, and offer to save it
    #[arg(long)]
    report: bool,
}

/// Takes the unchecked configuration, because it must also work if the file is not valid.
pub fn run(args: Args, config: &Result<Config, ConfigError>, log: &Log) -> ExitCode {
    let tools = check_tools();
    if args.report {
        return report(&tools, config, log);
    }
    if args.json {
        let tools: Vec<_> = tools.iter().map(to_json).collect();
        let result = json!({
            "version": VERSION,
            "os": env::consts::OS,
            "arch": env::consts::ARCH,
            "config_valid": config.is_ok(),
            "tools": tools,
        });
        print(&format!("{result}\n"));
        return ExitCode::SUCCESS;
    }

    let mut text = format!("Ciut {VERSION}\n");
    for check in &tools {
        let _ = writeln!(text, "{:<8} {}", check.tool.name(), describe(&check.state));
        if !matches!(check.state, ToolState::Ready { .. }) {
            let _ = writeln!(text, "{:<8} to install: {}", "", check.tool.install_hint());
        }
    }
    text.push_str("PDF and image features need none of these programs.\n");
    print(&text);
    if let Err(error) = config {
        eprintln!("ciut: {error}");
    }
    ExitCode::SUCCESS
}

fn describe(state: &ToolState) -> String {
    match state {
        ToolState::Ready { version } => version.clone(),
        ToolState::TooOld { version } => format!("{version} (too old)"),
        ToolState::Missing => "not installed".into(),
    }
}

fn to_json(check: &ToolCheck) -> serde_json::Value {
    let (state, version) = match &check.state {
        ToolState::Ready { version } => ("ready", Some(version)),
        ToolState::TooOld { version } => ("too_old", Some(version)),
        ToolState::Missing => ("missing", None),
    };
    json!({
        "name": check.tool.name(),
        "state": state,
        "version": version,
        "install": check.tool.install_hint(),
    })
}

fn report(tools: &[ToolCheck], config: &Result<Config, ConfigError>, log: &Log) -> ExitCode {
    let text = report_text(tools, config, log);
    print(&text);
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return ExitCode::SUCCESS;
    }
    print("\nSave this report as a file in this folder? [y/N] ");
    let mut answer = String::new();
    let _ = io::stdin().read_line(&mut answer);
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return ExitCode::SUCCESS;
    }
    match save(&text) {
        Ok(name) => {
            print(&format!("Saved as {name}. Ciut does not send it.\n"));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("ciut: cannot save the report: {error}");
            ExitCode::from(exit::FAILED)
        }
    }
}

/// Must not contain file names, paths, or settings of the user.
fn report_text(tools: &[ToolCheck], config: &Result<Config, ConfigError>, log: &Log) -> String {
    let mut text = format!(
        "Ciut: {VERSION}\nSystem: {} ({} {})\nTerminal: {}\n",
        system_version(),
        env::consts::OS,
        env::consts::ARCH,
        terminal(),
    );
    for check in tools {
        let _ = writeln!(text, "{}: {}", check.tool.name(), describe(&check.state));
    }
    let config = match config {
        Ok(_) => "valid",
        Err(ConfigError::Invalid { .. }) => "not valid",
        Err(_) => "cannot be read",
    };
    let _ = writeln!(text, "Configuration: {config}\n\nRecent errors:");
    let problems = log.recent_problems(RECENT_PROBLEMS);
    if problems.is_empty() {
        text.push_str("none\n");
    }
    for problem in problems {
        let _ = writeln!(text, "{problem}");
    }
    text
}

fn system_version() -> String {
    let version = if cfg!(windows) {
        output("cmd", &["/c", "ver"])
    } else if cfg!(target_os = "macos") {
        output("sw_vers", &["-productVersion"]).map(|version| format!("macOS {version}"))
    } else {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| {
                let name = text
                    .lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
                Some(name.trim_matches('"').to_owned())
            })
    };
    version.unwrap_or_else(|| "unknown version".into())
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !text.is_empty()).then_some(text)
}

fn terminal() -> String {
    let mut parts: Vec<String> = ["TERM_PROGRAM", "TERM", "COLORTERM"]
        .iter()
        .filter_map(|name| Some(format!("{name}={}", env::var(name).ok()?)))
        .collect();
    // Only whether these are set. Their values contain addresses and paths.
    for (name, label) in [
        ("WT_SESSION", "Windows Terminal"),
        ("TMUX", "tmux"),
        ("SSH_CONNECTION", "SSH"),
    ] {
        if env::var_os(name).is_some() {
            parts.push(label.into());
        }
    }
    if parts.is_empty() {
        "unknown".into()
    } else {
        parts.join(", ").replace(|c: char| c.is_control(), "")
    }
}

fn save(text: &str) -> io::Result<String> {
    let mut number = 1;
    loop {
        let name = match number {
            1 => "ciut-report.txt".to_owned(),
            _ => format!("ciut-report-{number}.txt"),
        };
        match File::create_new(&name) {
            Ok(mut file) => {
                file.write_all(text.as_bytes())?;
                return Ok(name);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && number < 1000 => {
                number += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Unlike `print!`, this does not panic if the reader is gone.
fn print(text: &str) {
    let mut stdout = io::stdout();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

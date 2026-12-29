use std::{
    collections::HashSet,
    fs,
    io::{self, IsTerminal, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::mpsc::channel,
};

use ciut_core::{
    Config, Destination, Error, Event, EventKind, JobId, Log, LogValue, Outcome, Preset, Queue,
    format_size,
};
use serde_json::{Value, json};

use crate::exit;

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

enum Message {
    Event(Event),
    Interrupt,
}

struct Entry {
    input: PathBuf,
    job: Option<JobId>,
    outcome: Option<Outcome>,
    warnings: Vec<String>,
    percent: u8,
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

    let (sender, messages) = channel();
    let events = sender.clone();
    let queue = Queue::new(args.jobs.unwrap_or(config.workers()), move |event| {
        let _ = events.send(Message::Event(event));
    });
    // Without this handler, Ctrl+C still stops Ciut but leaves temporary files.
    let _ = ctrlc::set_handler(move || {
        let _ = sender.send(Message::Interrupt);
    });

    let mut entries: Vec<Entry> = files
        .into_iter()
        .map(|input| {
            let job = ciut_core::compress(input.clone(), preset, destination.clone())
                .map(|job| queue.submit(job));
            let (job, outcome) = match job {
                Ok(id) => (Some(id), None),
                Err(error) => (None, Some(Outcome::Failed(error))),
            };
            Entry {
                input,
                job,
                outcome,
                warnings: Vec::new(),
                percent: 0,
            }
        })
        .collect();

    let show_progress = !args.json && io::stderr().is_terminal();
    let print = |entry: &Entry| {
        if show_progress {
            clear_progress();
        }
        if !args.json {
            print_entry(entry);
        }
        log_entry(entry, log);
    };
    let mut left = entries.len();
    for entry in entries.iter().filter(|entry| entry.outcome.is_some()) {
        print(entry);
        left -= 1;
    }
    while left > 0 {
        // The interrupt handler keeps the channel open.
        let Ok(message) = messages.recv() else { break };
        let event = match message {
            Message::Interrupt => {
                queue.cancel_all();
                continue;
            }
            Message::Event(event) => event,
        };
        let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.job == Some(event.job))
        else {
            continue;
        };
        match event.kind {
            EventKind::Started => {}
            EventKind::Progress(percent) => entry.percent = percent,
            EventKind::Warning(message) => entry.warnings.push(message),
            EventKind::Finished(outcome) => {
                entry.outcome = Some(outcome);
                print(entry);
                left -= 1;
            }
        }
        if show_progress && left > 0 {
            draw_progress(&entries, left);
        }
    }

    if args.json {
        let files: Vec<Value> = entries.iter().map(to_json).collect();
        print_line(&json!({ "files": files }).to_string());
    }
    ExitCode::from(exit_code(&entries))
}

/// Processing one file twice would waste time, and lose quality with `--in-place`.
fn without_duplicates(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    files
        .into_iter()
        .filter(|file| seen.insert(fs::canonicalize(file).unwrap_or_else(|_| file.clone())))
        .collect()
}

fn exit_code(entries: &[Entry]) -> u8 {
    let failed = |entry: &&Entry| {
        matches!(
            entry.outcome,
            None | Some(Outcome::Failed(_) | Outcome::Cancelled)
        )
    };
    let engine_missing = |entry: &Entry| {
        matches!(
            entry.outcome,
            Some(Outcome::Failed(Error::EngineMissing(_)))
        )
    };
    let failures = entries.iter().filter(failed).count();
    if failures == 0 {
        0
    } else if failures < entries.len() {
        exit::PARTLY_FAILED
    } else if entries.iter().all(engine_missing) {
        exit::ENGINE_MISSING
    } else {
        exit::FAILED
    }
}

/// Unlike `println!`, this does not panic if the reader is gone, such as with `| head`.
fn print_line(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}

fn print_entry(entry: &Entry) {
    let input = printable(&entry.input);
    for warning in &entry.warnings {
        eprintln!("{input}: warning: {warning}");
    }
    match &entry.outcome {
        Some(Outcome::Done(report)) => {
            let sizes = format!(
                "{} -> {}, {:.0}% saved",
                format_size(report.input_bytes),
                format_size(report.output_bytes()),
                report.saved_percent(),
            );
            for output in &report.outputs {
                print_line(&format!("{input}: {sizes}, {}", printable(&output.path)));
            }
        }
        Some(Outcome::NotSmaller { .. }) => {
            print_line(&format!("{input}: already small, nothing saved"));
        }
        Some(Outcome::Cancelled) | None => eprintln!("{input}: cancelled"),
        Some(Outcome::Failed(error)) => eprintln!("{input}: {error}"),
    }
}

/// A file name may contain control characters that would change the terminal.
fn printable(path: &Path) -> String {
    path.display()
        .to_string()
        .replace(|c: char| c.is_control(), "\u{fffd}")
}

fn draw_progress(entries: &[Entry], left: usize) {
    let total: u32 = entries
        .iter()
        .map(|entry| match entry.outcome {
            Some(_) => 100,
            None => u32::from(entry.percent),
        })
        .sum();
    let done = entries.len() - left;
    let percent = total / entries.len() as u32;
    let _ = write!(io::stderr(), "\r{done}/{} done, {percent}% ", entries.len());
}

fn clear_progress() {
    let _ = write!(io::stderr(), "\r{:40}\r", "");
}

fn to_json(entry: &Entry) -> Value {
    let mut value = match &entry.outcome {
        Some(Outcome::Done(report)) => json!({
            "status": "done",
            "input_bytes": report.input_bytes,
            "outputs": report
                .outputs
                .iter()
                .map(|output| json!({
                    "path": output.path.to_string_lossy(),
                    "bytes": output.bytes,
                }))
                .collect::<Vec<_>>(),
        }),
        Some(Outcome::NotSmaller { input_bytes, .. }) => json!({
            "status": "not_smaller",
            "input_bytes": input_bytes,
        }),
        Some(Outcome::Cancelled) | None => json!({ "status": "cancelled" }),
        Some(Outcome::Failed(error)) => json!({
            "status": "failed",
            "error": { "code": error.code(), "message": error.to_string() },
        }),
    };
    value["input"] = entry.input.to_string_lossy().into();
    value["warnings"] = entry.warnings.clone().into();
    value
}

fn log_entry(entry: &Entry, log: &Log) {
    let text = LogValue::Text;
    let number = LogValue::Number;
    let action = ("action", text("compress"));
    match &entry.outcome {
        Some(Outcome::Done(report)) => log.event(
            "job",
            &[
                action,
                ("result", text("done")),
                ("input_bytes", number(report.input_bytes)),
                ("output_bytes", number(report.output_bytes())),
            ],
        ),
        Some(Outcome::NotSmaller { input_bytes, .. }) => log.event(
            "job",
            &[
                action,
                ("result", text("not_smaller")),
                ("input_bytes", number(*input_bytes)),
            ],
        ),
        Some(Outcome::Cancelled) | None => {
            log.event("job", &[action, ("result", text("cancelled"))]);
        }
        Some(Outcome::Failed(error)) => log.event(
            "job",
            &[
                action,
                ("result", text("failed")),
                ("error", text(error.code())),
            ],
        ),
    }
}

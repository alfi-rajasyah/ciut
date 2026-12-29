//! Runs jobs and shows their progress and results, the same way for every command.

use std::{
    io::{self, IsTerminal, Write},
    num::NonZeroUsize,
    process::ExitCode,
    sync::mpsc::{Receiver, Sender, channel},
};

use ciut_core::{
    CancelToken, Error, Event, EventKind, Job, JobId, Log, Outcome, Queue, format_size,
};
use serde_json::{Map, Value, json};

use crate::exit;

/// One line in the results.
pub struct Item {
    /// What the user calls it, such as a file name or a title.
    pub label: String,
    /// Identifies the item in the JSON output.
    pub json: Map<String, Value>,
    /// An error is shown as the result of this item. The other items still run.
    pub job: Result<Job, Error>,
}

pub struct Options {
    /// Name of the action in the log.
    pub action: &'static str,
    pub workers: NonZeroUsize,
    pub json: bool,
}

enum Message {
    Event(Event),
    Interrupt,
}

/// Turns Ctrl+C into a cancellation. Without it, Ctrl+C or a closed terminal leaves temporary
/// files and running programs. Create it once, before the first slow step.
pub struct Interrupt {
    /// For work before the jobs.
    pub token: CancelToken,
    sender: Sender<Message>,
    messages: Receiver<Message>,
}

impl Interrupt {
    pub fn listen() -> Self {
        let (sender, messages) = channel();
        let token = CancelToken::default();
        let (handler_sender, handler_token) = (sender.clone(), token.clone());
        let _ = ctrlc::set_handler(move || {
            handler_token.cancel();
            let _ = handler_sender.send(Message::Interrupt);
        });
        Self {
            token,
            sender,
            messages,
        }
    }
}

struct Entry {
    label: String,
    json: Map<String, Value>,
    job: Option<JobId>,
    outcome: Option<Outcome>,
    warnings: Vec<String>,
    percent: u8,
    speed: u64,
}

pub fn run(items: Vec<Item>, options: &Options, interrupt: Interrupt, log: &Log) -> ExitCode {
    let Interrupt {
        sender, messages, ..
    } = interrupt;
    let events = sender.clone();
    let queue = Queue::new(options.workers, move |event| {
        let _ = events.send(Message::Event(event));
    });
    let mut entries: Vec<Entry> = items
        .into_iter()
        .map(|item| {
            let (job, outcome) = match item.job.map(|job| queue.submit(job)) {
                Ok(id) => (Some(id), None),
                Err(Error::Cancelled) => (None, Some(Outcome::Cancelled)),
                Err(error) => (None, Some(Outcome::Failed(error))),
            };
            Entry {
                label: item.label,
                json: item.json,
                job,
                outcome,
                warnings: Vec::new(),
                percent: 0,
                speed: 0,
            }
        })
        .collect();

    let show_progress = !options.json && io::stderr().is_terminal();
    let print = |entry: &Entry| {
        if show_progress {
            clear_progress();
        }
        if !options.json {
            print_entry(entry);
        }
        if let Some(outcome) = &entry.outcome {
            log.outcome(options.action, outcome);
        }
    };
    let mut left = entries.len();
    for entry in entries.iter().filter(|entry| entry.outcome.is_some()) {
        print(entry);
        left -= 1;
    }
    while left > 0 {
        // `sender` keeps the channel open.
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
            EventKind::Speed(speed) => entry.speed = speed,
            EventKind::Progress(percent) => entry.percent = percent,
            EventKind::Warning(message) => entry.warnings.push(message),
            EventKind::Finished(outcome) => {
                entry.outcome = Some(outcome);
                entry.speed = 0;
                print(entry);
                left -= 1;
            }
        }
        if show_progress && left > 0 {
            draw_progress(&entries, left);
        }
    }

    let code = exit_code(&entries);
    if options.json {
        let files: Vec<Value> = entries.into_iter().map(to_json).collect();
        print_line(&json!({ "files": files }).to_string());
    }
    ExitCode::from(code)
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
            Some(Outcome::Failed(
                Error::EngineMissing(_) | Error::EncoderMissing(_)
            ))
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
pub fn print_line(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}

/// A file name or title may contain control characters that would change the terminal.
pub fn printable(text: &str) -> String {
    text.replace(|c: char| c.is_control(), "\u{fffd}")
}

fn print_entry(entry: &Entry) {
    let label = printable(&entry.label);
    for warning in &entry.warnings {
        eprintln!("{label}: warning: {warning}");
    }
    match &entry.outcome {
        Some(Outcome::Done(report)) => {
            for output in &report.outputs {
                let result = format_size(report.output_bytes());
                let before = format_size(report.input_bytes);
                let saved = report.saved_percent();
                let sizes = if report.input_bytes == 0 {
                    // A download has no input to compare with.
                    format_size(output.bytes)
                } else if report.outputs.len() > 1 {
                    format_size(output.bytes)
                } else if saved < 0.0 {
                    // Only an edit or a conversion can be larger.
                    format!("{before} -> {result}")
                } else {
                    format!("{before} -> {result}, {saved:.0}% saved")
                };
                let path = printable(&output.path.to_string_lossy());
                print_line(&format!("{label}: {sizes}, {path}"));
            }
        }
        Some(Outcome::NotSmaller { .. }) => {
            print_line(&format!("{label}: already small, nothing saved"));
        }
        Some(Outcome::Cancelled) | None => eprintln!("{label}: cancelled"),
        Some(Outcome::Failed(error)) => eprintln!("{label}: {error}"),
    }
}

fn draw_progress(entries: &[Entry], left: usize) {
    let total: usize = entries
        .iter()
        .map(|entry| match entry.outcome {
            Some(_) => 100,
            None => usize::from(entry.percent),
        })
        .sum();
    let done = entries.len() - left;
    let percent = total / entries.len();
    let speed = match entries.iter().map(|entry| entry.speed).sum() {
        0 => String::new(),
        speed => format!(", {}/s", format_size(speed)),
    };
    let text = format!("{done}/{} done, {percent}%{speed}", entries.len());
    let _ = write!(io::stderr(), "\r{text:<50}");
}

fn clear_progress() {
    let _ = write!(io::stderr(), "\r{:50}\r", "");
}

fn to_json(entry: Entry) -> Value {
    let result = match &entry.outcome {
        Some(Outcome::Done(report)) => {
            let outputs: Vec<Value> = report
                .outputs
                .iter()
                .map(|output| {
                    json!({
                        "path": output.path.to_string_lossy(),
                        "bytes": output.bytes,
                    })
                })
                .collect();
            let mut result = json!({ "status": "done", "outputs": outputs });
            if report.input_bytes > 0 {
                result["input_bytes"] = report.input_bytes.into();
            }
            result
        }
        Some(Outcome::NotSmaller { input_bytes, .. }) => json!({
            "status": "not_smaller",
            "input_bytes": input_bytes,
        }),
        Some(Outcome::Cancelled) | None => json!({ "status": "cancelled" }),
        Some(Outcome::Failed(error)) => json!({
            "status": "failed",
            "error": error_json(error),
        }),
    };
    let mut value = entry.json;
    value.insert("warnings".into(), entry.warnings.into());
    if let Value::Object(result) = result {
        value.extend(result);
    }
    Value::Object(value)
}

pub fn error_json(error: &Error) -> Value {
    json!({ "code": error.code(), "message": error.to_string() })
}

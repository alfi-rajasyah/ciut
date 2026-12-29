use std::{
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::SystemTime,
};

use crate::{
    Destination, Error, EventKind, Output, OutputFile, Result,
    output::{self, Plan},
};

/// One action of an engine, with its options, such as "compress this image at quality 80".
///
/// Rules for implementations:
/// - Read from [`Context::inputs`] and never change those files.
/// - Write only to files from [`Context::create`] or [`Context::create_named`], and return them.
///   The queue saves them only if `run` succeeds, and deletes them in every other case.
/// - Call [`Context::check_cancelled`] often, at least every 100 ms if possible.
/// - Validate the content. A file extension proves nothing.
pub trait Task: Send + 'static {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>>;
}

/// A task together with its files.
pub struct Job {
    pub(crate) task: Box<dyn Task>,
    pub(crate) inputs: Vec<PathBuf>,
    pub(crate) destination: Destination,
    pub(crate) only_if_smaller: bool,
}

impl Job {
    /// `inputs` is empty for a job that starts from a URL.
    pub fn new(task: impl Task, inputs: Vec<PathBuf>, destination: Destination) -> Self {
        Self {
            task: Box::new(task),
            inputs,
            destination,
            only_if_smaller: false,
        }
    }

    /// Discards a result that is not smaller than the input. Every compress job needs this.
    pub fn only_if_smaller(mut self) -> Self {
        self.only_if_smaller = true;
        self
    }
}

/// How a job ended.
#[derive(Debug)]
pub enum Outcome {
    Done(Report),
    /// The result was not smaller, so Ciut discarded it.
    NotSmaller {
        input_bytes: u64,
        result_bytes: u64,
    },
    Cancelled,
    Failed(Error),
}

/// What a successful job produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Total size of all inputs before the job.
    pub input_bytes: u64,
    pub outputs: Vec<Output>,
}

impl Report {
    pub fn output_bytes(&self) -> u64 {
        self.outputs.iter().map(|output| output.bytes).sum()
    }

    /// Percentage saved. Negative if the outputs are larger, 0 without inputs.
    pub fn saved_percent(&self) -> f64 {
        if self.input_bytes == 0 {
            return 0.0;
        }
        100.0 - self.output_bytes() as f64 * 100.0 / self.input_bytes as f64
    }
}

/// Tells a running job to stop.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// What a running task may use.
pub struct Context<'a> {
    inputs: &'a [PathBuf],
    plan: &'a Plan,
    cancel: &'a CancelToken,
    emit: &'a (dyn Fn(EventKind) + Sync),
    percent: AtomicU8,
}

impl Context<'_> {
    pub fn inputs(&self) -> &[PathBuf] {
        self.inputs
    }

    /// The input of a task that works on exactly one file.
    pub fn input(&self) -> Result<&Path> {
        match self.inputs {
            [input] => Ok(input),
            _ => Err(Error::InvalidOptions("expected exactly one file".into())),
        }
    }

    /// Creates an output named after the first input: `photo.png` becomes `photo-{suffix}.{ext}`.
    pub fn create(&self, suffix: &str, extension: &str) -> Result<OutputFile> {
        self.plan.create(self.inputs.first(), suffix, extension)
    }

    /// The folder that gets the outputs. It may not exist yet.
    pub(crate) fn folder(&self) -> &Path {
        self.plan.folder()
    }

    /// Creates an output with its own name. Characters that are unsafe in a file name are
    /// replaced, so `stem` may come from a web page.
    pub fn create_named(&self, stem: &str, extension: &str) -> Result<OutputFile> {
        self.plan.create_named(stem, extension)
    }

    /// Reports progress from 0.0 to 1.0. Cheap to call often: only a new whole percent is sent.
    pub fn progress(&self, fraction: f32) {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
        if self.percent.fetch_max(percent, Ordering::Relaxed) < percent {
            (self.emit)(EventKind::Progress(percent));
        }
    }

    /// Reports how fast a download is, in bytes per second.
    pub fn speed(&self, bytes: u64) {
        (self.emit)(EventKind::Speed(bytes));
    }

    /// Tells the user about something that does not stop the job, such as a lost signature.
    pub fn warn(&self, message: impl Into<String>) {
        (self.emit)(EventKind::Warning(message.into()));
    }

    /// Returns [`Error::Cancelled`] if the job must stop.
    pub fn check_cancelled(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// For code that polls, such as a loop that waits for FFmpeg.
    pub fn cancel_token(&self) -> &CancelToken {
        self.cancel
    }
}

/// Size and time of an input, to notice a change before the original is replaced.
#[derive(PartialEq, Eq)]
struct Snapshot {
    bytes: u64,
    modified: Option<SystemTime>,
}

fn snapshot(path: &Path) -> Result<Snapshot> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(Error::NotAFile);
    }
    Ok(Snapshot {
        bytes: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

pub(crate) fn execute(
    job: Job,
    cancel: &CancelToken,
    emit: &(dyn Fn(EventKind) + Sync),
) -> Outcome {
    // A panic drops the unsaved outputs, which deletes them.
    let result = catch_unwind(AssertUnwindSafe(|| try_execute(&job, cancel, emit)));
    match result.unwrap_or(Err(Error::Crashed)) {
        Ok(outcome) => outcome,
        Err(Error::Cancelled) => Outcome::Cancelled,
        // An engine may report a stop as another error, such as a killed process.
        Err(_) if cancel.is_cancelled() => Outcome::Cancelled,
        Err(error) => Outcome::Failed(error),
    }
}

fn try_execute(
    job: &Job,
    cancel: &CancelToken,
    emit: &(dyn Fn(EventKind) + Sync),
) -> Result<Outcome> {
    let before = snapshots(&job.inputs)?;
    let input_bytes = before.iter().map(|input| input.bytes).sum();
    let plan = Plan::new(&job.destination, &job.inputs)?;
    let cx = Context {
        inputs: &job.inputs,
        plan: &plan,
        cancel,
        emit,
        percent: AtomicU8::new(0),
    };

    let files = job.task.run(&cx)?;
    cx.check_cancelled()?;

    if matches!(job.destination, Destination::InPlace) && files.len() != 1 {
        return Err(Error::InvalidOptions(
            "a file can only be replaced by exactly one result".into(),
        ));
    }
    let mut result_bytes = 0;
    for file in &files {
        let bytes = file.bytes()?;
        if bytes == 0 {
            return Err(Error::Failed("the result is empty".into()));
        }
        result_bytes += bytes;
    }
    if job.only_if_smaller && result_bytes >= input_bytes {
        return Ok(Outcome::NotSmaller {
            input_bytes,
            result_bytes,
        });
    }
    if matches!(job.destination, Destination::InPlace) && snapshots(&job.inputs)? != before {
        return Err(Error::InputChanged);
    }
    Ok(Outcome::Done(Report {
        input_bytes,
        outputs: output::commit(files)?,
    }))
}

fn snapshots(inputs: &[PathBuf]) -> Result<Vec<Snapshot>> {
    inputs.iter().map(|path| snapshot(path)).collect()
}

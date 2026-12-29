//! The queue as the user sees it, including the jobs that finished.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use ciut_core::{Event, EventKind, Job, JobId, Log, Outcome, Queue};

use crate::{actions::Action, download::Request};

pub enum State {
    Waiting,
    Running {
        percent: u8,
        /// Bytes per second of a download.
        speed: Option<u64>,
    },
    Finished(Outcome),
}

/// What a job does.
pub enum Work {
    Run(Action),
    Download {
        request: Box<Request>,
        folder: PathBuf,
    },
}

impl Work {
    /// The name in the log.
    fn id(&self) -> &'static str {
        match self {
            Self::Run(action) => action.id(),
            Self::Download { .. } => "download",
        }
    }
}

pub struct Item {
    id: Option<JobId>,
    work: Work,
    /// File name of the input, or title of the download.
    pub name: String,
    pub state: State,
    pub warnings: Vec<String>,
}

impl Item {
    pub fn is_finished(&self) -> bool {
        matches!(self.state, State::Finished(_))
    }

    pub fn is_compression(&self) -> bool {
        matches!(self.work, Work::Run(action) if action.is_compression())
    }

    /// A download that stopped continues where it was.
    pub fn can_retry(&self) -> bool {
        let stopped = matches!(
            self.state,
            State::Finished(Outcome::Failed(_) | Outcome::Cancelled)
        );
        stopped && matches!(self.work, Work::Download { .. })
    }
}

#[derive(Default)]
pub struct Totals {
    pub failed: usize,
    /// Only of the jobs that compressed a file.
    pub input_bytes: u64,
    pub output_bytes: u64,
}

pub struct Jobs {
    queue: Queue,
    log: Arc<Log>,
    pub items: Vec<Item>,
    pub cursor: usize,
    /// The cursor follows the job that started last, until the user moves it.
    follows: bool,
}

impl Jobs {
    pub fn new(queue: Queue, log: Arc<Log>) -> Self {
        Self {
            queue,
            log,
            items: Vec::new(),
            cursor: 0,
            follows: true,
        }
    }

    pub fn run(&mut self, action: Action, name: String, job: ciut_core::Result<Job>) {
        self.submit(Work::Run(action), name, job);
    }

    pub fn download(&mut self, request: Request, folder: PathBuf) {
        let (title, job) = (request.title.clone(), request.job(folder.clone()));
        let work = Work::Download {
            request: Box::new(request),
            folder,
        };
        self.submit(work, title, job);
    }

    /// Runs the download at the cursor again.
    pub fn retry_current(&mut self) {
        let Some(item) = self.items.get(self.cursor).filter(|item| item.can_retry()) else {
            return;
        };
        if let Work::Download { request, folder } = &item.work {
            let job = request.job(folder.clone());
            let (id, state) = self.start(item.work.id(), job);
            let item = &mut self.items[self.cursor];
            (item.id, item.state) = (id, state);
            item.warnings.clear();
        }
    }

    fn start(&self, work: &'static str, job: ciut_core::Result<Job>) -> (Option<JobId>, State) {
        match job {
            Ok(job) => (Some(self.queue.submit(job)), State::Waiting),
            Err(error) => {
                let outcome = Outcome::Failed(error);
                self.log.outcome(work, &outcome);
                (None, State::Finished(outcome))
            }
        }
    }

    fn submit(&mut self, work: Work, name: String, job: ciut_core::Result<Job>) {
        let (id, state) = self.start(work.id(), job);
        self.items.push(Item {
            id,
            work,
            name,
            state,
            warnings: Vec::new(),
        });
        self.follows = true;
    }

    /// Returns whether the job saved a file in this folder.
    pub fn apply(&mut self, event: Event, folder: &Path) -> bool {
        let found = self
            .items
            .iter()
            .position(|item| item.id == Some(event.job));
        let Some(index) = found else {
            return false;
        };
        let item = &mut self.items[index];
        match event.kind {
            EventKind::Started => {
                item.state = State::Running {
                    percent: 0,
                    speed: None,
                };
                if self.follows {
                    self.cursor = index;
                }
            }
            EventKind::Progress(new) => {
                if let State::Running { percent, .. } = &mut item.state {
                    *percent = new;
                }
            }
            EventKind::Speed(new) => {
                if let State::Running { speed, .. } = &mut item.state {
                    *speed = Some(new);
                }
            }
            EventKind::Warning(message) => item.warnings.push(message),
            EventKind::Finished(outcome) => {
                self.log.outcome(item.work.id(), &outcome);
                let saved_here = matches!(&outcome, Outcome::Done(report)
                    if report.outputs.iter().any(|output| output.path.parent() == Some(folder)));
                item.state = State::Finished(outcome);
                return saved_here;
            }
        }
        false
    }

    pub fn current(&self) -> Option<&Item> {
        self.items.get(self.cursor)
    }

    pub fn move_to(&mut self, index: usize) {
        self.cursor = index.min(self.items.len().saturating_sub(1));
        self.follows = false;
    }

    pub fn cancel_current(&self) {
        if let Some(id) = self.current().and_then(|item| item.id) {
            self.queue.cancel(id);
        }
    }

    pub fn cancel_all(&self) {
        self.queue.cancel_all();
    }

    pub fn clear_finished(&mut self) {
        self.items.retain(|item| !item.is_finished());
        self.move_to(self.cursor);
        self.follows = true;
    }

    /// Number of jobs that wait or run.
    pub fn active(&self) -> usize {
        self.items.iter().filter(|item| !item.is_finished()).count()
    }

    pub fn totals(&self) -> Totals {
        let mut totals = Totals::default();
        for item in &self.items {
            match &item.state {
                State::Finished(Outcome::Done(report)) if item.is_compression() => {
                    totals.input_bytes += report.input_bytes;
                    totals.output_bytes += report.output_bytes();
                }
                State::Finished(Outcome::Failed(_)) => totals.failed += 1,
                _ => {}
            }
        }
        totals
    }
}

/// Percentage saved, never below 0.
pub fn saved_percent(input: u64, output: u64) -> f64 {
    if input == 0 {
        return 0.0;
    }
    (100.0 - output as f64 * 100.0 / input as f64).max(0.0)
}

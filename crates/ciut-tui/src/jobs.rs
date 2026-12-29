//! The queue as the user sees it, including the jobs that finished.

use std::{path::Path, sync::Arc};

use ciut_core::{Event, EventKind, Job, JobId, Log, Outcome, Queue};

use crate::actions::Action;

pub enum State {
    Waiting,
    Running(u8),
    Finished(Outcome),
}

pub struct Item {
    id: Option<JobId>,
    action: Action,
    /// File name of the input.
    pub name: String,
    pub state: State,
    pub warnings: Vec<String>,
}

impl Item {
    pub fn is_finished(&self) -> bool {
        matches!(self.state, State::Finished(_))
    }
}

#[derive(Default)]
pub struct Totals {
    pub failed: usize,
    /// Only of the jobs that saved a file.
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

    pub fn submit(&mut self, action: Action, name: String, job: ciut_core::Result<Job>) {
        let (id, state) = match job {
            Ok(job) => (Some(self.queue.submit(job)), State::Waiting),
            Err(error) => {
                let outcome = Outcome::Failed(error);
                self.log.outcome(action.id(), &outcome);
                (None, State::Finished(outcome))
            }
        };
        self.items.push(Item {
            id,
            action,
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
                item.state = State::Running(0);
                if self.follows {
                    self.cursor = index;
                }
            }
            EventKind::Progress(percent) => item.state = State::Running(percent),
            // Only downloads have a speed.
            EventKind::Speed(_) => {}
            EventKind::Warning(message) => item.warnings.push(message),
            EventKind::Finished(outcome) => {
                self.log.outcome(item.action.id(), &outcome);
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
                State::Finished(Outcome::Done(report)) => {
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

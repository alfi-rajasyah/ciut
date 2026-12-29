use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
};

use crate::{CancelToken, Job, Outcome, job::execute};

/// Identifies a job in its queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(u64);

#[derive(Debug)]
pub struct Event {
    pub job: JobId,
    pub kind: EventKind,
}

/// Every job gets exactly one `Finished`, and nothing after it. `Started` is missing if the job
/// was cancelled while it waited.
#[derive(Debug)]
pub enum EventKind {
    Started,
    /// Whole percent. It only goes up.
    Progress(u8),
    /// Bytes per second. Only downloads send this.
    Speed(u64),
    Warning(String),
    Finished(Outcome),
}

/// Runs jobs in the background, in the order they were submitted.
///
/// Dropping the queue cancels all jobs and waits until their temporary files are gone.
pub struct Queue {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    on_event: Box<dyn Fn(Event) + Send + Sync>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    waiting: VecDeque<(JobId, Job)>,
    running: HashMap<JobId, CancelToken>,
    closed: bool,
}

impl Queue {
    /// `workers` is the number of jobs that run at the same time.
    ///
    /// `on_event` runs on the thread that caused the event, so it must return quickly. Usually it
    /// sends the event to a channel. It must not panic.
    pub fn new(workers: NonZeroUsize, on_event: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            wake: Condvar::new(),
            on_event: Box::new(on_event),
        });
        let workers = (0..workers.get())
            .map(|_| {
                let shared = Arc::clone(&shared);
                thread::spawn(move || shared.work())
            })
            .collect();
        Self { shared, workers }
    }

    pub fn submit(&self, job: Job) -> JobId {
        let mut state = self.shared.lock();
        let id = JobId(state.next_id);
        state.next_id += 1;
        state.waiting.push_back((id, job));
        drop(state);
        self.shared.wake.notify_one();
        id
    }

    /// Cancels a job. Does nothing if it already finished.
    pub fn cancel(&self, id: JobId) {
        let mut state = self.shared.lock();
        if let Some(token) = state.running.get(&id) {
            token.cancel();
        } else if let Some(index) = state.waiting.iter().position(|(waiting, _)| *waiting == id) {
            state.waiting.remove(index);
            drop(state);
            self.shared
                .emit(id, EventKind::Finished(Outcome::Cancelled));
        }
    }

    pub fn cancel_all(&self) {
        self.shared.cancel_all(false);
    }

    /// Number of jobs that have not started yet.
    pub fn waiting(&self) -> usize {
        self.shared.lock().waiting.len()
    }

    /// Number of jobs that run now.
    pub fn running(&self) -> usize {
        self.shared.lock().running.len()
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.shared.cancel_all(true);
        self.shared.wake.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // No code panics while it holds the lock, so the state is valid.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, job: JobId, kind: EventKind) {
        (self.on_event)(Event { job, kind });
    }

    fn cancel_all(&self, close: bool) {
        let mut state = self.lock();
        state.closed |= close;
        for token in state.running.values() {
            token.cancel();
        }
        let waiting = std::mem::take(&mut state.waiting);
        drop(state);
        for (id, _) in waiting {
            self.emit(id, EventKind::Finished(Outcome::Cancelled));
        }
    }

    fn work(&self) {
        while let Some((id, job, cancel)) = self.next() {
            self.emit(id, EventKind::Started);
            let outcome = execute(job, &cancel, &|kind| self.emit(id, kind));
            self.lock().running.remove(&id);
            self.emit(id, EventKind::Finished(outcome));
        }
    }

    /// Waits for a job. Returns `None` when the queue closes.
    fn next(&self) -> Option<(JobId, Job, CancelToken)> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some((id, job)) = state.waiting.pop_front() {
                let cancel = CancelToken::default();
                state.running.insert(id, cancel.clone());
                return Some((id, job, cancel));
            }
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

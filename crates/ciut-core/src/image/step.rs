use std::{
    panic::resume_unwind,
    sync::{
        Condvar, Mutex, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

use crate::{Context, Result};

const POLL: Duration = Duration::from_millis(50);

/// Cancelled steps that may still run. New steps wait when there are more, so that repeated
/// cancelling cannot fill the memory.
const MAX_ABANDONED: usize = 2;

static ABANDONED: Mutex<usize> = Mutex::new(0);
static FINISHED: Condvar = Condvar::new();

/// Runs `step`, which cannot stop early, on its own thread. If the job is cancelled, this returns
/// at once and the step ends in the background. It gets no access to the output file, so its
/// result is lost.
pub(super) fn run<T: Send + 'static>(
    cx: &Context<'_>,
    step: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let mut abandoned = ABANDONED.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        cx.check_cancelled()?;
        if *abandoned < MAX_ABANDONED {
            break;
        }
        (abandoned, _) = FINISHED
            .wait_timeout(abandoned, POLL)
            .unwrap_or_else(PoisonError::into_inner);
    }
    drop(abandoned);

    let (sender, receiver) = mpsc::channel();
    let worker = thread::spawn(move || {
        // The receiver is gone if the job was cancelled.
        let _ = sender.send(step());
    });
    loop {
        match receiver.recv_timeout(POLL) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) => {
                if let Err(cancelled) = cx.check_cancelled() {
                    *ABANDONED.lock().unwrap_or_else(PoisonError::into_inner) += 1;
                    thread::spawn(move || {
                        let _ = worker.join();
                        *ABANDONED.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
                        FINISHED.notify_all();
                    });
                    return Err(cancelled);
                }
            }
            // The step panicked. The queue reports that as a crash of the job.
            Err(RecvTimeoutError::Disconnected) => match worker.join() {
                Err(panic) => resume_unwind(panic),
                Ok(()) => unreachable!("a step that ends sends its result"),
            },
        }
    }
}

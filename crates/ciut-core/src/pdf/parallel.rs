use std::{
    num::NonZeroUsize,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    thread,
};

use crate::{Context, Error, Result};

/// Enough for deeply nested objects in a page.
const STACK_BYTES: usize = 16 << 20;

/// Calls `work` for each index below `count` on up to `max_threads` threads. Returns the results
/// in order, or the first error. The progress goes from 0 to 1.
pub(super) fn run<T: Send>(
    cx: &Context<'_>,
    count: usize,
    max_threads: usize,
    work: impl Fn(usize) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let work = || -> Result<Vec<(usize, T)>> {
        let mut results = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                break;
            }
            let result = cx.check_cancelled().and_then(|()| work(index));
            if result.is_err() {
                failed.store(true, Ordering::Relaxed);
            }
            results.push((index, result?));
            let done = done.fetch_add(1, Ordering::Relaxed) + 1;
            cx.progress(done as f32 / count as f32);
        }
        Ok(results)
    };
    let threads = thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(max_threads)
        .min(count);
    let results = thread::scope(|scope| {
        let running: Vec<_> = (0..threads)
            .map(|_| {
                thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(scope, work)
            })
            .collect();
        running
            .into_iter()
            .map(|thread| thread?.join().unwrap_or(Err(Error::Crashed)))
            .collect::<Result<Vec<_>>>()
    })?;
    let mut results: Vec<_> = results.into_iter().flatten().collect();
    results.sort_unstable_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}

use std::sync::Arc;

use super::{Format, Quality, picture::Picture, step};
use crate::{Context, Error, Result};

/// A result of at least this part of the target is good enough to stop the search.
const GOOD_ENOUGH: f64 = 0.95;

/// Finds the best quality that fits in `target` bytes. `smallest` is a result that was too large.
pub(super) fn search(
    cx: &Context<'_>,
    picture: Arc<Picture>,
    format: Format,
    target: u64,
    keep_smallest: bool,
    mut smallest: Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    let (mut low, mut high) = format.quality_range();
    let steps = f32::from(high - low).log2().ceil() + 1.0;
    let mut best = None;
    let mut progress = 0.4;
    while low <= high {
        cx.progress(progress);
        progress += 0.5 / steps;
        let quality = low.midpoint(high);
        let picture = Arc::clone(&picture);
        let result = step::run(cx, move || format.encode(&picture, Quality::Lossy(quality)))?;
        if result.len() as u64 <= target {
            let enough = result.len() as f64 >= target as f64 * GOOD_ENOUGH;
            best = Some(result);
            if enough {
                break;
            }
            low = quality + 1;
        } else {
            let is_smallest = smallest
                .as_ref()
                .is_none_or(|smallest| result.len() < smallest.len());
            if is_smallest {
                smallest = Some(result);
            }
            high = quality - 1;
        }
    }
    if let Some(best) = best {
        return Ok(best);
    }
    let smallest = smallest.expect("the search encodes at least once");
    smallest_or_error(cx, smallest, keep_smallest)
}

/// For a target size that no result reached.
pub(super) fn smallest_or_error(
    cx: &Context<'_>,
    smallest: Vec<u8>,
    keep: bool,
) -> Result<Vec<u8>> {
    if !keep {
        return Err(Error::TargetNotReached {
            smallest: smallest.len() as u64,
        });
    }
    cx.warn("the target size is not possible, so this is the smallest result");
    Ok(smallest)
}

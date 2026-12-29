use std::sync::Arc;

use super::{Format, Quality, picture::Picture, png, step};
use crate::{Context, Error, Result};

/// A result of at least this part of the target is good enough to stop the search.
const GOOD_ENOUGH: f64 = 0.95;

/// Finds the best quality that fits in `target` bytes.
pub(super) fn compress(
    cx: &Context<'_>,
    data: Vec<u8>,
    format: Format,
    target: u64,
    keep_smallest: bool,
) -> Result<Vec<u8>> {
    if data.len() as u64 <= target {
        // The queue sees that this is not smaller and keeps the original.
        return Ok(data);
    }
    let fits = |result: &[u8]| result.len() as u64 <= target;
    let data = Arc::new(data);
    let mut smallest: Option<Vec<u8>> = None;
    let mut keep_if_smaller = |result: Vec<u8>| {
        if smallest
            .as_ref()
            .is_none_or(|smallest| result.len() < smallest.len())
        {
            smallest = Some(result);
        }
    };

    if format == Format::Png {
        let png = Arc::clone(&data);
        let result = step::run(cx, move || png::optimize(&png, png::Effort::Medium))?;
        if fits(&result) {
            return Ok(result);
        }
        if png::is_animated(&data) {
            // Decoding would keep only the first frame.
            return smallest_or_error(cx, result, keep_smallest);
        }
        keep_if_smaller(result);
    }
    let picture: Arc<Picture> = Arc::new(step::run(cx, move || format.decode(&data))?);
    let encode = |quality: Quality| {
        let picture = Arc::clone(&picture);
        step::run(cx, move || format.encode(&picture, quality))
    };
    if format == Format::WebP && picture.from_lossless {
        let result = encode(Quality::Lossless)?;
        if fits(&result) {
            return Ok(result);
        }
        keep_if_smaller(result);
    }

    let (mut low, mut high) = format.quality_range();
    let steps = f32::from(high - low).log2().ceil() + 1.0;
    let mut best = None;
    let mut progress = 0.3;
    while low <= high {
        cx.progress(progress);
        progress += 0.6 / steps;
        let quality = low.midpoint(high);
        let result = encode(Quality::Lossy(quality))?;
        if fits(&result) {
            let enough = result.len() as f64 >= target as f64 * GOOD_ENOUGH;
            best = Some(result);
            if enough {
                break;
            }
            low = quality + 1;
        } else {
            keep_if_smaller(result);
            high = quality - 1;
        }
    }
    if let Some(best) = best {
        return Ok(best);
    }
    let smallest = smallest.expect("the search encodes at least once");
    smallest_or_error(cx, smallest, keep_smallest)
}

fn smallest_or_error(cx: &Context<'_>, smallest: Vec<u8>, keep: bool) -> Result<Vec<u8>> {
    if !keep {
        return Err(Error::TargetNotReached {
            smallest: smallest.len() as u64,
        });
    }
    cx.warn("the target size is not possible, so this is the smallest result");
    Ok(smallest)
}

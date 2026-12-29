use crate::{Error, OutputFile, Result};

/// Attempts before the one with the lowest bitrate.
const ATTEMPTS: u32 = 4;
/// The part of a target that each attempt plans to use. Encoders do not hit a bitrate exactly.
const PLANNED: f64 = 0.97;

/// The total bitrate that fills `target` bytes in `seconds`.
pub(super) fn total_rate(target: u64, seconds: f64) -> f64 {
    target as f64 * 8.0 * PLANNED / seconds
}

/// Encodes with a lower bitrate until the result fits in `target`.
///
/// `lowest` is the bitrate of the lowest acceptable quality. Ciut always tries it before it gives
/// up, so the size in [`Error::TargetNotReached`] is one that it really produced.
pub(super) fn fit(
    target: u64,
    keep_smallest: bool,
    rate: f64,
    lowest: f64,
    mut encode: impl FnMut(f64) -> Result<OutputFile>,
) -> Result<OutputFile> {
    let mut rate = rate.max(lowest);
    let mut before = None;
    for attempt in 1.. {
        let file = encode(rate)?;
        let bytes = file.bytes()?;
        if bytes <= target {
            return Ok(file);
        }
        if rate <= lowest {
            return if keep_smallest {
                Ok(file)
            } else {
                Err(Error::TargetNotReached { smallest: bytes })
            };
        }
        let now = (rate, bytes as f64);
        rate = if attempt < ATTEMPTS {
            next_rate(target as f64 * PLANNED, before, now).max(lowest)
        } else {
            lowest
        };
        before = Some(now);
    }
    unreachable!("the loop ends at the lowest bitrate")
}

/// The bitrate that should give `goal` bytes, from one or two results that were too large. Each
/// result is a bitrate and a size.
fn next_rate(goal: f64, before: Option<(f64, f64)>, now: (f64, f64)) -> f64 {
    let (rate, bytes) = now;
    // Correct if the size only depends on the bitrate.
    let in_proportion = rate * goal / bytes;
    // Two results also show the part that is always there, such as the sound.
    let on_line = before.and_then(|(old_rate, old_bytes)| {
        let slope = (old_bytes - bytes) / (old_rate - rate);
        (slope > 0.0).then(|| rate - (bytes - goal) / slope)
    });
    on_line.map_or(in_proportion, |rate| rate.min(in_proportion))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_bitrate_after_two_results() {
        // 500 bytes are always there, and each unit of the bitrate adds 2 bytes.
        let bytes = |rate: f64| 500.0 + 2.0 * rate;
        let goal = 1000.0;
        let first = (1000.0, bytes(1000.0));
        let second = next_rate(goal, None, first);
        assert_eq!(second, 400.0);
        let third = next_rate(goal, Some(first), (second, bytes(second)));
        assert!((bytes(third) - goal).abs() < 0.001);
    }
}

use crate::{Error, Result};

/// Attempts before the one with the lowest bitrate.
const ATTEMPTS: u32 = 4;
/// The part of a target that each attempt plans to use. Encoders do not hit a bitrate exactly.
const PLANNED: f64 = 0.97;
/// A result that uses less of the target than this is worth another attempt, if a higher bitrate
/// was too much.
const TOO_SMALL: f64 = 0.7;

/// The total bitrate that fills `target` bytes in `seconds`.
pub(super) fn total_rate(target: u64, seconds: f64) -> f64 {
    target as f64 * 8.0 * PLANNED / seconds
}

/// Encodes with other bitrates until the result fits in `target`. `encode` returns a result and its
/// size in bytes.
///
/// `lowest` is the bitrate of the lowest acceptable quality. Ciut always tries it before it gives
/// up, so the size in [`Error::TargetNotReached`] is one that it really produced.
pub(super) fn fit<T>(
    target: u64,
    keep_smallest: bool,
    rate: f64,
    lowest: f64,
    mut encode: impl FnMut(f64) -> Result<(T, u64)>,
) -> Result<T> {
    let goal = target as f64 * PLANNED;
    let mut rate = rate.max(lowest);
    let mut too_large = None;
    let mut fitting: Option<(T, (f64, f64))> = None;
    for attempt in 1.. {
        let (file, bytes) = encode(rate)?;
        let now = (rate, bytes as f64);
        let before = too_large;
        if bytes > target {
            if fitting.is_none() && rate <= lowest {
                return if keep_smallest {
                    Ok(file)
                } else {
                    Err(Error::TargetNotReached { smallest: bytes })
                };
            }
            too_large = Some(now);
        } else if fitting.as_ref().is_none_or(|(_, best)| now.1 > best.1) {
            fitting = Some((file, now));
        }

        let Some((file, best)) = fitting.take() else {
            rate = if attempt < ATTEMPTS {
                next_rate(goal, before, now).max(lowest)
            } else {
                lowest
            };
            continue;
        };
        match too_large {
            Some(too_large) if attempt < ATTEMPTS && best.1 < target as f64 * TOO_SMALL => {
                rate = between(goal, best, too_large);
                fitting = Some((file, best));
            }
            _ => return Ok(file),
        }
    }
    unreachable!("the loop ends at the lowest bitrate")
}

/// The bitrate that should give `goal` bytes, from a result that is too small and one that is too
/// large.
fn between(goal: f64, small: (f64, f64), large: (f64, f64)) -> f64 {
    small.0 + (large.0 - small.0) * (goal - small.1) / (large.1 - small.1)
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

    #[test]
    fn tries_a_higher_bitrate_if_the_result_became_too_small() {
        // An encoder that misses the bitrate by a lot the second time.
        let sizes = [2100, 1050, 300, 950];
        let mut rates = Vec::new();
        let result = fit(1000, false, 1000.0, 10.0, |rate| {
            rates.push(rate);
            Ok((rates.len(), sizes[rates.len() - 1]))
        });
        assert_eq!(result.unwrap(), 4);
        assert!(rates[2] < rates[3] && rates[3] < rates[1], "{rates:?}");
    }

    #[test]
    fn keeps_a_small_result_if_no_other_fits() {
        let sizes = [2000, 300, 1100, 1200];
        let mut attempts = 0;
        let result = fit(1000, false, 1000.0, 10.0, |_| {
            attempts += 1;
            Ok((attempts, sizes[attempts - 1]))
        });
        assert_eq!(result.unwrap(), 2);
        assert_eq!(attempts, 4);
    }

    #[test]
    fn accepts_a_simple_video_that_does_not_need_the_bitrate() {
        let mut attempts = 0;
        let result = fit(1000, false, 1000.0, 10.0, |_| {
            attempts += 1;
            Ok(((), 100))
        });
        assert!(result.is_ok());
        assert_eq!(attempts, 1);
    }
}

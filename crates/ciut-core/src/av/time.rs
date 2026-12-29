use std::time::Duration;

use crate::{Error, Result};

/// A part of a video or audio file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimeRange {
    pub start: Duration,
    /// `None` is the end of the file.
    pub end: Option<Duration>,
}

impl TimeRange {
    /// Start and length in seconds, for a file that is `duration` seconds long.
    pub(super) fn within(self, duration: f64) -> Result<(f64, f64)> {
        let start = self.start.as_secs_f64();
        let end = self
            .end
            .map_or(duration, |end| end.as_secs_f64().min(duration));
        if self.end.is_some_and(|end| end <= self.start) {
            return Err(Error::InvalidOptions("the end is before the start".into()));
        }
        if start >= duration {
            return Err(Error::InvalidOptions(
                "the start is after the end of the file".into(),
            ));
        }
        Ok((start, end - start))
    }
}

/// The text is not a time such as `1:30`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected a time such as 90, 1:30, or 01:02:03.5")]
pub struct ParseTimeError;

/// Reads a time such as `90` (seconds), `1:30`, or `01:02:03.5`.
pub fn parse_time(text: &str) -> Result<Duration, ParseTimeError> {
    let mut parts = text.trim().rsplit(':');
    let last = parts.next().unwrap_or_default();
    let (whole, fraction) = match last.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (last, None),
    };
    let seconds = digits(whole)?;
    let nanoseconds = match fraction {
        Some(fraction) => {
            digits(fraction)?;
            let nine: String = fraction
                .chars()
                .chain("000000000".chars())
                .take(9)
                .collect();
            nine.parse().map_err(|_| ParseTimeError)?
        }
        None => 0,
    };
    let bigger: Vec<u64> = parts.map(digits).collect::<Result<_, _>>()?;
    let (minutes, hours) = match bigger[..] {
        [] => (0, 0),
        [minutes] if seconds < 60 => (minutes, 0),
        [minutes, hours] if seconds < 60 && minutes < 60 => (minutes, hours),
        _ => return Err(ParseTimeError),
    };
    Ok(Duration::new(
        hours * 3600 + minutes * 60 + seconds,
        nanoseconds,
    ))
}

fn digits(text: &str) -> Result<u64, ParseTimeError> {
    // The limit keeps the sum of all parts far away from an overflow.
    let valid = (1..=9).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit());
    if !valid {
        return Err(ParseTimeError);
    }
    text.parse().map_err(|_| ParseTimeError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_times() {
        let seconds = |text| parse_time(text).map(|time| time.as_secs_f64());
        assert_eq!(seconds("90"), Ok(90.0));
        assert_eq!(seconds(" 1:30 "), Ok(90.0));
        assert_eq!(seconds("100:00"), Ok(6000.0));
        assert_eq!(seconds("01:02:03.5"), Ok(3723.5));
        assert_eq!(seconds("00:00:04.023000000"), Ok(4.023));
        for bad in [
            "",
            ":",
            "1:",
            ":5",
            "-1",
            "1:60",
            "1:60:00",
            "1:2:3:4",
            "1.",
            "1.5:00",
            "1e3",
            "NaN",
            "9999999999",
        ] {
            assert_eq!(parse_time(bad), Err(ParseTimeError), "{bad}");
        }
    }

    #[test]
    fn limits_a_range_to_the_file() {
        let range = |start, end: Option<u64>| TimeRange {
            start: Duration::from_secs(start),
            end: end.map(Duration::from_secs),
        };
        assert_eq!(range(2, Some(5)).within(10.0).unwrap(), (2.0, 3.0));
        assert_eq!(range(2, Some(50)).within(10.0).unwrap(), (2.0, 8.0));
        assert_eq!(range(2, None).within(10.0).unwrap(), (2.0, 8.0));
        assert!(range(5, Some(5)).within(10.0).is_err());
        assert!(range(10, None).within(10.0).is_err());
    }
}

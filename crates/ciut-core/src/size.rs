/// The text is not a size such as `200KB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected a size such as 200KB or 2MB")]
pub struct ParseSizeError;

/// Reads a size such as `200KB`, `1.5 MB`, or `900` (bytes).
///
/// Units are powers of 1000, so a result also fits an upload limit that counts in 1024.
pub fn parse_size(text: &str) -> Result<u64, ParseSizeError> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let factor = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        _ => return Err(ParseSizeError),
    };
    let bytes = number.parse::<f64>().map_err(|_| ParseSizeError)? * factor;
    if (1.0..1e18).contains(&bytes) {
        Ok(bytes as u64)
    } else {
        Err(ParseSizeError)
    }
}

/// Writes a size for people, such as `12.1 MB`.
pub fn format_size(bytes: u64) -> String {
    let value = bytes as f64;
    // The limits are where one decimal would round up to 1000.0.
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..999_950 => format!("{:.1} KB", value / 1e3),
        999_950..999_950_000 => format!("{:.1} MB", value / 1e6),
        _ => format!("{:.1} GB", value / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("200KB"), Ok(200_000));
        assert_eq!(parse_size(" 1.5 mb "), Ok(1_500_000));
        assert_eq!(parse_size("900"), Ok(900));
        for bad in ["", "KB", "-1KB", "0", "1.2.3MB", "5 TBs", "1e99"] {
            assert_eq!(parse_size(bad), Err(ParseSizeError), "{bad}");
        }
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(12_100_000), "12.1 MB");
        assert_eq!(format_size(999_999), "1.0 MB");
    }
}

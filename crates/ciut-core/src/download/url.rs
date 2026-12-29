use std::fmt;

use super::DownloadError;

const MAX_BYTES: usize = 8192;

/// A complete `http` or `https` address without a user name or password.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DownloadUrl(String);

impl DownloadUrl {
    /// Accepts what a user pastes, so spaces around the address are fine.
    pub fn parse(text: &str) -> Result<Self, DownloadError> {
        let text = text.trim();
        // The URL standard drops line breaks, but here they are a sign of a wrong paste.
        if text.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Err(DownloadError::InvalidUrl);
        }
        let url = url::Url::parse(text).map_err(|_| DownloadError::InvalidUrl)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(DownloadError::InvalidUrl);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(DownloadError::LoginRequired);
        }
        // This form has only ASCII characters, so it survives every code page of Windows.
        let url = String::from(url);
        if url.len() > MAX_BYTES {
            return Err(DownloadError::InvalidUrl);
        }
        Ok(Self(url))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Hides the address, so it cannot end up in a log.
impl fmt::Debug for DownloadUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DownloadUrl(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_web_addresses() {
        let parse = |text| DownloadUrl::parse(text).map(|url| url.0);
        assert_eq!(
            parse(" https://example.com/v?id=1&x=a%20b \n").unwrap(),
            "https://example.com/v?id=1&x=a%20b"
        );
        assert_eq!(
            parse("HTTP://bücher.example/é").unwrap(),
            "http://xn--bcher-kva.example/%C3%A9"
        );
        for text in [
            "",
            "--exec=calc",
            "example.com/video",
            "ytsearch:cats",
            "file:///etc/passwd",
            "ftp://example.com/a",
            "https://",
            "https://example.com/a\n--exec=calc",
            "https://example.com/a b",
        ] {
            assert!(
                matches!(parse(text), Err(DownloadError::InvalidUrl)),
                "{text}"
            );
        }
        assert!(matches!(
            parse("https://user:secret@example.com"),
            Err(DownloadError::LoginRequired)
        ));
    }

    #[test]
    fn debug_output_hides_the_address() {
        let url = DownloadUrl::parse("https://example.com/secret").unwrap();
        assert_eq!(format!("{url:?}"), "DownloadUrl(..)");
    }
}

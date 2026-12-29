use crate::Tool;

/// Why a download did not work.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DownloadError {
    #[error("enter a complete address that starts with http:// or https://")]
    InvalidUrl,
    #[error("no video found at this address")]
    NoVideo,
    #[error("the video is private, deleted, or not available in your region")]
    Unavailable,
    #[error("the site asks for a login, which Ciut does not support")]
    LoginRequired,
    #[error("the video has copy protection (DRM), which Ciut does not support")]
    Drm,
    #[error("the video is live or has not started yet")]
    Live,
    #[error("this address is a playlist, open it to choose videos")]
    Playlist,
    #[error("the video is not available in this format")]
    FormatUnavailable,
    #[error("the same download is already running")]
    AlreadyRunning,
    /// Only for [`Source::public`](super::Source::public).
    #[error("this address leads to a private network, which is not allowed here")]
    NotPublic,
    #[error("the connection to the site failed, try again to continue")]
    Network,
    /// A message from yt-dlp. It can contain the address.
    #[error("{0}\nA new version of yt-dlp can solve this: {hint}", hint = Tool::YtDlp.install_hint())]
    YtDlp(String),
}

impl DownloadError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::InvalidUrl => "download_invalid_url",
            Self::NoVideo => "download_no_video",
            Self::Unavailable => "download_unavailable",
            Self::LoginRequired => "download_login_required",
            Self::Drm => "download_drm",
            Self::Live => "download_live",
            Self::Playlist => "download_playlist",
            Self::FormatUnavailable => "download_format_unavailable",
            Self::AlreadyRunning => "download_already_running",
            Self::NotPublic => "download_not_public",
            Self::Network => "download_network",
            Self::YtDlp(_) => "download_yt_dlp",
        }
    }

    /// Finds the reason in the messages of yt-dlp.
    pub(super) fn from_stderr(stderr: &str) -> Self {
        let Some(message) = stderr
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("ERROR: "))
        else {
            let last = stderr.lines().rev().find(|line| !line.trim().is_empty());
            return Self::YtDlp(clean(last.unwrap_or("yt-dlp stopped without a message")));
        };
        let lower = message.to_lowercase();
        let has = |parts: &[&str]| parts.iter().any(|part| lower.contains(part));
        // The order matters: many messages about a login also say "unavailable".
        if has(&["drm"]) {
            Self::Drm
        } else if has(&[
            "sign in",
            "log in",
            "login",
            "logged-in",
            "registered users",
            "--cookies",
            "--username",
            "members-only",
            "subscribers",
            "http error 401",
        ]) {
            Self::LoginRequired
        } else if has(&["requested format is not available"]) {
            Self::FormatUnavailable
        } else if has(&["live event will begin", "premieres in", "is offline"]) {
            Self::Live
        } else if has(&["unsupported url", "no video formats", "no media found"]) {
            Self::NoVideo
        } else if has(&[
            "private video",
            "video unavailable",
            "not available in your",
            "not available from your",
            "geo restrict",
            "geo-restrict",
            "has been removed",
            "http error 404",
            "http error 410",
        ]) {
            Self::Unavailable
        } else if has(&[
            "timed out",
            "failed to resolve",
            "name resolution",
            "getaddrinfo",
            "connection refused",
            "connection reset",
            "connection aborted",
            "network is unreachable",
            "incompleteread",
            "bytes read",
            "transporterror",
            "remote end closed",
        ]) {
            Self::Network
        } else {
            Self::YtDlp(clean(message))
        }
    }
}

/// The message without its request to report a bug, which is for users of yt-dlp itself.
fn clean(message: &str) -> String {
    let message = message.split("; please report this").next().unwrap_or("");
    super::inspect::printable(message)
        .chars()
        .take(300)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_reason() {
        let reason = DownloadError::from_stderr;
        assert_eq!(
            reason("WARNING: x\nERROR: [generic] Unsupported URL: https://example.com/\n"),
            DownloadError::NoVideo
        );
        assert_eq!(
            reason("ERROR: [youtube] abc: Sign in to confirm your age. Use --cookies"),
            DownloadError::LoginRequired
        );
        assert_eq!(
            reason("ERROR: [x] 1: This video is DRM protected"),
            DownloadError::Drm
        );
        assert_eq!(
            reason("ERROR: \r[download] Got error: 5 bytes read, 10 more expected"),
            DownloadError::Network
        );
        assert_eq!(
            reason("ERROR: [x] 1: Strange\u{1b}[31m; please report this issue on GitHub"),
            DownloadError::YtDlp("[x] 1: Strange\u{fffd}[31m".into())
        );
        assert_eq!(
            reason("Usage: yt-dlp\n\nyt-dlp: error: no such option: --x\n"),
            DownloadError::YtDlp("yt-dlp: error: no such option: --x".into())
        );
    }
}

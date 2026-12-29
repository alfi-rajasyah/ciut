//! Saves video and audio from a web page with the yt-dlp that the user installed.
//!
//! Start with [`DownloadUrl::parse`] and [`inspect`], and let the user choose from the result.

mod error;
mod inspect;
mod url;
mod yt_dlp;

pub use error::DownloadError;
pub use inspect::{Entry, Found, Playlist, Quality, Subtitle, Video, inspect};
pub use url::DownloadUrl;

/// Show this before the first download.
pub const REMINDER: &str = "Download only content that you are allowed to download.";

/// Where to find one video.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Source {
    url: DownloadUrl,
    /// Position in the playlist at `url`, starting at 1. Only for a playlist whose videos have no
    /// address of their own.
    item: Option<u32>,
}

/// The type of a video file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Container {
    /// Plays almost everywhere.
    #[default]
    Mp4,
    /// Not every site has it.
    Webm,
    /// Takes the best quality, whatever its codec is.
    Mkv,
}

impl Container {
    pub const ALL: [Self; 3] = [Self::Mp4, Self::Webm, Self::Mkv];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
            Self::Mkv => "mkv",
        }
    }
}

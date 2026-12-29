//! Saves video and audio from a web page with the yt-dlp that the user installed.
//!
//! Start with [`DownloadUrl::parse`] and [`inspect`], let the user choose from the result, and
//! submit a [`Download`] for each video.

mod error;
mod folder;
mod inspect;
mod public;
mod task;
mod url;
mod yt_dlp;

pub use error::DownloadError;
pub use inspect::{Entry, Found, Playlist, Quality, Subtitle, Video, inspect, inspect_public};
pub use task::{AudioFormat, Download, Format, Placement, Subtitles};
pub use url::DownloadUrl;

/// Show this before the first download, and then set
/// [`download_reminder_seen`](crate::Config::download_reminder_seen).
pub const REMINDER: &str = "Download only content that you are allowed to download.";

/// Where to find one video.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Source {
    url: DownloadUrl,
    /// Position in the playlist at `url`, starting at 1. Only for a playlist whose videos have no
    /// address of their own.
    item: Option<u32>,
    public_only: bool,
}

impl Source {
    /// For someone at another computer, such as a user of the web page. Neither the address nor
    /// anything behind it, such as a redirect, can reach this computer or its network. Then the
    /// error is [`DownloadError::NotPublic`].
    ///
    /// It connects without the proxy of the system, so it does not work where that is required.
    pub fn public(url: DownloadUrl, item: Option<u32>) -> Self {
        Self {
            url,
            item,
            public_only: true,
        }
    }

    pub fn url(&self) -> &DownloadUrl {
        &self.url
    }

    pub fn item(&self) -> Option<u32> {
        self.item
    }
}

impl From<DownloadUrl> for Source {
    /// For an address that has one video. A playlist needs [`inspect`] first.
    fn from(url: DownloadUrl) -> Self {
        Self {
            url,
            item: None,
            public_only: false,
        }
    }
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

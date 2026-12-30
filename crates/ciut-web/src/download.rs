//! Downloads for the page. All of them stay away from this computer and its network, because the
//! user can be somewhere else.

use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use ciut_core::{
    CancelToken, Destination, Job, Preset, compress,
    download::{
        AudioFormat, Container, Download, DownloadError, DownloadUrl, Format, Found, Placement,
        Source, Subtitles, inspect_public,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::error::Refused;

type Result<T> = std::result::Result<T, Refused>;

const LOOK_UP_LIMIT: Duration = Duration::from_secs(120);
const PARALLEL_LOOK_UPS: usize = 2;

/// Asks sites what they have.
pub struct LookUp(Arc<Semaphore>);

impl Default for LookUp {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(PARALLEL_LOOK_UPS)))
    }
}

/// Stops yt-dlp when the browser does not wait any more.
struct CancelOnDrop(CancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl LookUp {
    pub async fn run(&self, url: &str) -> Result<Value> {
        let url = DownloadUrl::parse(url).map_err(ciut_core::Error::from)?;
        let cancel = CancelOnDrop(CancelToken::default());
        let token = cancel.0.clone();
        let work = async {
            let permit = Arc::clone(&self.0).acquire_owned().await;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                inspect_public(&url, &token)
            })
            .await
        };
        let found = tokio::time::timeout(LOOK_UP_LIMIT, work)
            .await
            .map_err(|_| ciut_core::Error::from(DownloadError::Network))?
            .map_err(|_| ciut_core::Error::Crashed)??;
        Ok(describe(&found))
    }
}

fn describe(found: &Found) -> Value {
    let source = |source: &Source| json!({ "url": source.url().as_str(), "item": source.item() });
    match found {
        Found::Video(video) => json!({
            "title": video.title,
            "videos": [{
                "title": video.title,
                "source": source(&video.source),
                "seconds": video.duration.map(|duration| duration.as_secs()),
            }],
            "details": {
                "qualities": video.qualities.iter().map(|quality| json!({
                    "format": quality.container.extension(),
                    "resolution": quality.resolution,
                    "bytes": quality.bytes,
                })).collect::<Vec<_>>(),
                "audio_bytes": video.audio_bytes,
                "subtitles": video.subtitles.iter().map(|subtitle| json!({
                    "language": subtitle.language,
                    "automatic": subtitle.automatic,
                })).collect::<Vec<_>>(),
                "has_thumbnail": video.has_thumbnail,
            },
        }),
        Found::Playlist(playlist) => json!({
            "title": playlist.title,
            "videos": playlist.entries.iter().map(|entry| json!({
                "title": entry.title,
                "source": source(&entry.source),
                "seconds": entry.duration.map(|duration| duration.as_secs()),
            })).collect::<Vec<_>>(),
        }),
    }
}

/// One video with the choices of the user.
#[derive(Deserialize)]
pub struct NewDownload {
    /// Only shown to people.
    pub title: String,
    source: NewSource,
    /// Extension of the result.
    format: String,
    /// The best one if missing.
    resolution: Option<u32>,
    subtitles: Option<String>,
    #[serde(default)]
    embed_subtitles: bool,
    thumbnail: Option<Place>,
    /// Name of a preset.
    compress: Option<String>,
}

#[derive(Deserialize)]
struct NewSource {
    url: String,
    item: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Place {
    Separate,
    Embedded,
}

impl NewDownload {
    pub fn job(&self, destination: Destination) -> Result<Job> {
        let url = DownloadUrl::parse(&self.source.url).map_err(ciut_core::Error::from)?;
        let source = Source::public(url, self.source.item);
        let format = parse_format(&self.format, self.resolution).ok_or_else(invalid)?;
        let mut download = Download::new(source, format);
        download.subtitles = self.subtitles.clone().map(|language| Subtitles {
            languages: vec![language],
            placement: if self.embed_subtitles {
                Placement::Embedded
            } else {
                Placement::Separate
            },
        });
        download.thumbnail = self.thumbnail.as_ref().map(|place| match place {
            Place::Separate => Placement::Separate,
            Place::Embedded => Placement::Embedded,
        });
        let Some(preset) = &self.compress else {
            return Ok(download.job(destination)?);
        };
        let preset: Preset = preset.parse().map_err(|_| invalid())?;
        Ok(download.job_then(destination, move |file| {
            compress(file, preset, Destination::BesideInput)
        })?)
    }
}

fn parse_format(extension: &str, max_resolution: Option<u32>) -> Option<Format> {
    let mut containers = Container::ALL.into_iter();
    let mut audio = AudioFormat::ALL.into_iter();
    containers
        .find(|container| container.extension() == extension)
        .map(|container| Format::Video {
            container,
            max_resolution,
        })
        .or_else(|| {
            audio
                .find(|format| format.extension() == extension)
                .map(Format::Audio)
        })
}

fn invalid() -> Refused {
    Refused::new(
        StatusCode::BAD_REQUEST,
        "invalid_options",
        "these options are not valid",
    )
}

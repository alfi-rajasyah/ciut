use std::{collections::BTreeMap, time::Duration};

use serde_json::Value;

use super::{Container, DownloadError, DownloadUrl, Source, yt_dlp};
use crate::{CancelToken, Result};

/// What is at an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Video(Video),
    Playlist(Playlist),
}

/// All text comes from the site, without control characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Video {
    pub source: Source,
    pub title: String,
    pub duration: Option<Duration>,
    /// Best first in each container. Empty if the site does not say what it has, then only the
    /// best quality can be downloaded.
    pub qualities: Vec<Quality>,
    /// Estimated size of the audio alone.
    pub audio_bytes: Option<u64>,
    pub subtitles: Vec<Subtitle>,
    pub has_thumbnail: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quality {
    pub container: Container,
    /// The short side in pixels, such as 1080, also for a vertical video.
    pub resolution: u32,
    /// Estimated size with audio, if the site has enough information.
    pub bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subtitle {
    /// Language code, such as `en` or `pt-BR`.
    pub language: String,
    /// Made by a computer, from the sound or from another language.
    pub automatic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    pub title: String,
    pub entries: Vec<Entry>,
}

/// A video in a playlist. Use one job for each video that the user chooses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub source: Source,
    pub title: String,
    pub duration: Option<Duration>,
}

/// Asks the site what is at this address. This can take many seconds, so do not call it on the
/// thread of the user interface.
pub fn inspect(url: &DownloadUrl, cancel: &CancelToken) -> Result<Found> {
    inspect_source(url.clone().into(), cancel)
}

/// The same for [`Source::public`]. All sources in the result are public too.
pub fn inspect_public(url: &DownloadUrl, cancel: &CancelToken) -> Result<Found> {
    inspect_source(Source::public(url.clone(), None), cancel)
}

fn inspect_source(source: Source, cancel: &CancelToken) -> Result<Found> {
    let mut command = yt_dlp::command();
    command.args(["--dump-single-json", "--flat-playlist"]);
    let mut json = None;
    yt_dlp::run(command, &source, cancel, |line| {
        // An invalid line would be a message, not the result.
        json = json.take().or_else(|| serde_json::from_str(line).ok());
        Ok(())
    })?;
    let json: Value = json.ok_or(DownloadError::NoVideo)?;
    Ok(found(source, &json)?)
}

fn found(source: Source, json: &Value) -> Result<Found, DownloadError> {
    match json["entries"].as_array() {
        Some(entries) => {
            let entries: Vec<Entry> = entries
                .iter()
                .zip(1..)
                .filter(|(entry, _)| entry.is_object())
                .map(|(entry, position)| self::entry(&source, entry, position))
                .collect();
            if entries.is_empty() {
                return Err(DownloadError::NoVideo);
            }
            Ok(Found::Playlist(Playlist {
                title: title(json),
                entries,
            }))
        }
        None => video(source, json).map(Found::Video),
    }
}

fn entry(playlist: &Source, json: &Value, position: u32) -> Entry {
    let is_link = matches!(json["_type"].as_str(), Some("url" | "url_transparent"));
    let own_url = json["url"]
        .as_str()
        .filter(|_| is_link)
        .and_then(|url| DownloadUrl::parse(url).ok());
    let source = match own_url {
        Some(url) => Source {
            url,
            item: None,
            ..*playlist
        },
        None => Source {
            url: playlist.url.clone(),
            item: Some(position),
            ..*playlist
        },
    };
    Entry {
        source,
        title: title(json),
        duration: duration(json),
    }
}

fn video(source: Source, json: &Value) -> Result<Video, DownloadError> {
    if is_live(json) {
        return Err(DownloadError::Live);
    }
    let duration = duration(json);
    let formats: Vec<Format> = json["formats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|format| format["has_drm"] != Value::Bool(true))
        .map(|format| Format::new(format, duration))
        .collect();
    Ok(Video {
        source,
        title: title(json),
        duration,
        qualities: Container::ALL
            .into_iter()
            .flat_map(|container| qualities(&formats, container))
            .collect(),
        audio_bytes: best_audio(&formats, Container::Mkv).and_then(|audio| audio.bytes),
        subtitles: subtitles(json),
        has_thumbnail: json["thumbnail"].is_string(),
    })
}

pub(super) fn is_live(json: &Value) -> bool {
    json["is_live"] == Value::Bool(true)
        || matches!(
            json["live_status"].as_str(),
            Some("is_live" | "is_upcoming")
        )
}

struct Format<'a> {
    /// `None` for audio, or if the site does not tell.
    resolution: Option<u32>,
    has_video: bool,
    has_audio: bool,
    video_codec: &'a str,
    extension: &'a str,
    rate: f64,
    bytes: Option<u64>,
}

impl<'a> Format<'a> {
    fn new(json: &'a Value, duration: Option<Duration>) -> Self {
        let text = |key: &str| json[key].as_str().unwrap_or_default();
        let side = |key: &str| json[key].as_f64().filter(|side| *side >= 1.0);
        let rate = json["tbr"].as_f64().unwrap_or_default();
        let bytes = ["filesize", "filesize_approx"]
            .into_iter()
            .find_map(|key| json[key].as_f64())
            .or_else(|| Some(rate * 125.0 * duration?.as_secs_f64()))
            .filter(|bytes| *bytes >= 1.0)
            .map(|bytes| bytes as u64);
        Self {
            resolution: side("height")
                .into_iter()
                .chain(side("width"))
                .reduce(f64::min)
                .map(|side| side as u32),
            has_video: text("vcodec") != "none",
            has_audio: text("acodec") != "none",
            video_codec: text("vcodec"),
            extension: text("ext"),
            rate,
            bytes,
        }
    }

    fn fits(&self, container: Container) -> bool {
        container != Container::Webm || self.extension == "webm"
    }

    /// Follows the order that yt-dlp uses for the same container.
    fn codec_rank(&self, container: Container) -> u32 {
        let is = |names: &[&str]| names.iter().any(|name| self.video_codec.starts_with(name));
        if is(&["avc", "h264"]) {
            if container == Container::Mp4 { 9 } else { 1 }
        } else if is(&["av01"]) {
            4
        } else if is(&["vp9", "vp09"]) {
            3
        } else if is(&["hev", "hvc", "h265"]) {
            2
        } else {
            0
        }
    }
}

fn best_audio<'a>(formats: &'a [Format<'a>], container: Container) -> Option<&'a Format<'a>> {
    formats
        .iter()
        .filter(|format| !format.has_video && format.has_audio && format.fits(container))
        .max_by(|a, b| a.rate.total_cmp(&b.rate))
}

fn qualities(formats: &[Format<'_>], container: Container) -> Vec<Quality> {
    let audio = best_audio(formats, container);
    // Sorted by resolution.
    let mut best: BTreeMap<u32, &Format<'_>> = BTreeMap::new();
    for format in formats {
        let usable = format.has_video
            && format.fits(container)
            // WebM needs its own audio. The other containers take any audio, or none.
            && (container != Container::Webm || format.has_audio || audio.is_some());
        let Some(resolution) = format.resolution.filter(|_| usable) else {
            continue;
        };
        let order = |format: &Format<'_>| (format.codec_rank(container), format.rate);
        let current = best.entry(resolution).or_insert(format);
        if order(format) > order(current) {
            *current = format;
        }
    }
    best.into_iter()
        .rev()
        .map(|(resolution, format)| Quality {
            container,
            resolution,
            bytes: match audio {
                Some(audio) if !format.has_audio => format
                    .bytes
                    .zip(audio.bytes)
                    .map(|(video, audio)| video.saturating_add(audio)),
                _ => format.bytes,
            },
        })
        .collect()
}

fn subtitles(json: &Value) -> Vec<Subtitle> {
    let languages = |key: &str, automatic| {
        json[key]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(language, _)| is_language(language))
            .map(move |(language, _)| Subtitle {
                language: language.clone(),
                automatic,
            })
            .collect::<Vec<_>>()
    };
    let mut subtitles = languages("subtitles", false);
    for automatic in languages("automatic_captions", true) {
        if !subtitles
            .iter()
            .any(|known| known.language == automatic.language)
        {
            subtitles.push(automatic);
        }
    }
    subtitles
}

/// yt-dlp reads a language as a pattern, and some sites offer a chat as a language.
pub(super) fn is_language(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 40
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && !matches!(text, "all" | "live_chat" | "rechat" | "danmaku")
}

pub(super) fn title(json: &Value) -> String {
    let text = ["title", "id"]
        .into_iter()
        .filter_map(|key| json[key].as_str())
        .find(|text| !text.trim().is_empty());
    printable(text.unwrap_or("video").trim())
}

/// Text from a site can contain control characters that would change the terminal.
pub(super) fn printable(text: &str) -> String {
    text.replace(|c: char| c.is_control(), "\u{fffd}")
}

fn duration(json: &Value) -> Option<Duration> {
    let seconds = json["duration"].as_f64().filter(|seconds| *seconds > 0.0)?;
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn source() -> Source {
        Source {
            url: DownloadUrl::parse("https://example.com/list").unwrap(),
            item: None,
            public_only: true,
        }
    }

    #[test]
    fn lists_what_the_site_has() {
        let video = |ext, codec, width, height, bytes| {
            json!({ "ext": ext, "vcodec": codec, "acodec": "none", "width": width,
                "height": height, "filesize": bytes, "tbr": 1000 })
        };
        let json = json!({
            "title": "A\u{1b}title",
            "duration": 10.5,
            "thumbnail": "https://example.com/a.jpg",
            "formats": [
                { "ext": "mhtml", "vcodec": "none", "acodec": "none", "height": 90 },
                { "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "tbr": 128, "filesize": 10 },
                { "ext": "webm", "vcodec": "none", "acodec": "opus", "tbr": 160, "filesize": 20 },
                video("mp4", "avc1.64", 1920, 1080, 1000),
                video("webm", "vp9", 1920, 1080, 700),
                video("webm", "vp9", 3840, 2160, 5000),
                { "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "width": 360, "height": 640,
                    "tbr": 800 },
                { "ext": "mp4", "vcodec": "avc1", "height": 4320, "has_drm": true },
            ],
            "subtitles": { "en": [], "live_chat": [] },
            "automatic_captions": { "en": [], "id": [], "a,all": [] },
        });
        let Found::Video(video) = found(source(), &json).unwrap() else {
            panic!("not a video");
        };
        assert_eq!(video.title, "A\u{fffd}title");
        assert_eq!(video.audio_bytes, Some(20));
        assert!(video.has_thumbnail);
        let list = |container| {
            video
                .qualities
                .iter()
                .filter(|quality| quality.container == container)
                .map(|quality| (quality.resolution, quality.bytes.unwrap()))
                .collect::<Vec<_>>()
        };
        // The last one is an estimate from its bit rate.
        assert_eq!(
            list(Container::Mp4),
            [(2160, 5020), (1080, 1020), (360, 1_050_000)]
        );
        assert_eq!(list(Container::Webm), [(2160, 5020), (1080, 720)]);
        assert_eq!(
            list(Container::Mkv),
            [(2160, 5020), (1080, 720), (360, 1_050_000)]
        );
        let subtitles: Vec<_> = video
            .subtitles
            .iter()
            .map(|subtitle| (subtitle.language.as_str(), subtitle.automatic))
            .collect();
        assert_eq!(subtitles, [("en", false), ("id", true)]);
    }

    #[test]
    fn finds_the_videos_of_a_playlist() {
        let json = json!({
            "title": "List",
            "entries": [
                { "_type": "url", "url": "https://example.com/1", "title": "One", "duration": 3 },
                { "_type": "url", "url": "ytsearch:x", "id": "two" },
                null,
                { "title": "Four", "url": "https://cdn.example.com/4.mp4" },
            ],
        });
        let Found::Playlist(playlist) = found(source(), &json).unwrap() else {
            panic!("not a playlist");
        };
        let entries: Vec<_> = playlist
            .entries
            .iter()
            .map(|entry| (&*entry.title, entry.source.url.as_str(), entry.source.item))
            .collect();
        assert!(
            playlist
                .entries
                .iter()
                .all(|entry| entry.source.public_only)
        );
        assert_eq!(
            entries,
            [
                ("One", "https://example.com/1", None),
                ("two", "https://example.com/list", Some(2)),
                ("Four", "https://example.com/list", Some(4)),
            ]
        );
    }

    #[test]
    fn refuses_live_videos_and_empty_lists() {
        assert_eq!(
            found(source(), &json!({ "is_live": true })),
            Err(DownloadError::Live)
        );
        assert_eq!(
            found(source(), &json!({ "entries": [] })),
            Err(DownloadError::NoVideo)
        );
    }
}

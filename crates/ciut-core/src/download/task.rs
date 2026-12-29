use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde_json::Value;

use super::{
    Container, DownloadError, Source,
    folder::WorkFolder,
    inspect::{is_live, title},
    yt_dlp,
};
use crate::{Context, Destination, Error, Job, OutputFile, Result, Task, Tool, ToolState};

/// Speed that changes all the time is hard to read.
const SPEED_INTERVAL: Duration = Duration::from_millis(500);
/// yt-dlp still has to join the parts after the last byte arrived.
const DOWNLOAD_SHARE: f64 = 0.98;

/// Saves one video, or only its audio.
///
/// A download that failed or was cancelled leaves a hidden folder in the output folder. The same
/// download continues from there within 7 days.
#[derive(Clone, Debug)]
pub struct Download {
    pub source: Source,
    pub format: Format,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Video {
        container: Container,
        /// The best quality up to this resolution, or the lowest one if all are higher. Without
        /// it, the best of all.
        max_resolution: Option<u32>,
    },
    Audio(AudioFormat),
}

impl Default for Format {
    fn default() -> Self {
        Self::Video {
            container: Container::default(),
            max_resolution: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AudioFormat {
    #[default]
    Mp3,
    /// In an M4A file.
    Aac,
    Opus,
}

impl AudioFormat {
    pub const ALL: [Self; 3] = [Self::Mp3, Self::Aac, Self::Opus];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "m4a",
            Self::Opus => "opus",
        }
    }
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Video { container, .. } => container.extension(),
            Self::Audio(format) => format.extension(),
        }
    }

    fn arguments(self) -> Vec<String> {
        let list = |arguments: &[&str]| arguments.iter().map(|&text| text.to_owned()).collect();
        match self {
            Self::Video {
                container,
                max_resolution,
            } => {
                let resolution = match max_resolution {
                    Some(pixels) => format!("res:{pixels}"),
                    None => "res".into(),
                };
                let (select, codecs) = match container {
                    // Older players know only these codecs in MP4.
                    Container::Mp4 => ("bv*+ba/b", ",vcodec:h264,acodec:aac"),
                    Container::Webm => ("bv*[ext=webm]+ba[ext=webm]/b[ext=webm]", ""),
                    Container::Mkv => ("bv*+ba/b", ""),
                };
                let extension = container.extension();
                list(&[
                    "--format",
                    select,
                    "--format-sort",
                    &format!("{resolution}{codecs}"),
                    "--merge-output-format",
                    extension,
                    "--remux-video",
                    extension,
                ])
            }
            Self::Audio(format) => {
                // The site often has AAC or Opus. Then yt-dlp does not encode it again.
                let (name, codec, quality) = match format {
                    AudioFormat::Mp3 => ("mp3", "acodec", "192K"),
                    AudioFormat::Aac => ("m4a", "acodec:aac", "192K"),
                    AudioFormat::Opus => ("opus", "acodec:opus", "128K"),
                };
                list(&[
                    "--format",
                    "ba/b",
                    "--format-sort",
                    codec,
                    "--extract-audio",
                    "--audio-format",
                    name,
                    "--audio-quality",
                    quality,
                ])
            }
        }
    }
}

impl Download {
    /// `destination` must be a folder or a file, because there is no input to save beside.
    pub fn job(self, destination: Destination) -> Result<Job> {
        match destination {
            Destination::Folder(_) | Destination::File(_) => {
                Ok(Job::new(self, Vec::new(), destination))
            }
            Destination::BesideInput | Destination::InPlace => Err(Error::InvalidOptions(
                "choose a folder for the download".into(),
            )),
        }
    }

    fn fetch(&self, cx: &Context<'_>, folder: &Path) -> Result<Fetched> {
        let mut command = yt_dlp::command();
        command
            // Relative names, because yt-dlp gives characters such as % and : in a path a meaning.
            .current_dir(folder)
            .args(["--output", "media.%(ext)s"])
            .args(["--no-simulate", "--progress", "--newline", "--no-mtime"])
            // Each line is a JSON list, in ASCII. Quotes in a title cannot break it.
            .args([
                "--print",
                "before_dl:[\"info\",%(.{title,id,is_live,live_status,playlist_count,requested_formats,format_id,filesize,filesize_approx})j]",
                "--print",
                "after_move:[\"file\",%(filepath)j]",
                "--progress-template",
                "download:[\"progress\",%(info.format_id)j,%(progress.{status,downloaded_bytes,total_bytes,total_bytes_estimate,speed,fragment_index,fragment_count})j]",
            ])
            .args(self.format.arguments());

        let mut title = None;
        let mut file = None;
        let mut progress = Progress::default();
        let mut last_speed: Option<Instant> = None;
        yt_dlp::run(command, &self.source, cx.cancel_token(), |line| {
            let Ok(line) = serde_json::from_str::<Value>(line) else {
                return Ok(());
            };
            match line[0].as_str() {
                Some("info") => {
                    let info = &line[1];
                    if is_live(info) {
                        return Err(DownloadError::Live.into());
                    }
                    if self.source.item.is_none()
                        && info["playlist_count"]
                            .as_u64()
                            .is_some_and(|count| count > 1)
                    {
                        return Err(DownloadError::Playlist.into());
                    }
                    title = Some(self::title(info));
                    progress = Progress::new(info);
                }
                Some("progress") => {
                    let state = &line[2];
                    if let Some(fraction) =
                        progress.update(line[1].as_str().unwrap_or_default(), state)
                    {
                        cx.progress((fraction * DOWNLOAD_SHARE) as f32);
                    }
                    if let Some(speed) = state["speed"].as_f64()
                        && last_speed.is_none_or(|last| last.elapsed() >= SPEED_INTERVAL)
                    {
                        last_speed = Some(Instant::now());
                        cx.speed(speed as u64);
                    }
                }
                Some("file") => file = line[1].as_str().map(PathBuf::from),
                _ => {}
            }
            Ok(())
        })?;
        let file = file.ok_or(DownloadError::NoVideo)?;
        Ok(Fetched {
            title: title.unwrap_or_else(|| "video".into()),
            // Only the name, so a strange answer cannot point to a file somewhere else.
            media: folder.join(file.file_name().ok_or(DownloadError::NoVideo)?),
        })
    }
}

struct Fetched {
    title: String,
    media: PathBuf,
}

impl Task for Download {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        if Tool::Ffmpeg.check() == ToolState::Missing {
            return Err(Error::EngineMissing(Tool::Ffmpeg));
        }
        let folder = WorkFolder::open(cx.folder(), &(&self.source, self.format))?;
        let result = self.fetch(cx, folder.path()).and_then(|fetched| {
            let mut output = cx.create_named(&fetched.title, self.format.extension())?;
            if fetched.media.extension().and_then(|text| text.to_str())
                != Some(self.format.extension())
            {
                return Err(DownloadError::FormatUnavailable.into());
            }
            output.take(&fetched.media)?;
            Ok(vec![output])
        });
        match &result {
            Ok(_) => folder.delete(),
            Err(_) => folder.keep(),
        }
        result
    }
}

/// Video and audio often arrive one after the other, and each starts at zero.
#[derive(Default)]
struct Progress {
    /// Format, size, and the fraction that arrived.
    parts: Vec<(String, f64, f64)>,
}

impl Progress {
    fn new(info: &Value) -> Self {
        let single = [info.clone()];
        let formats = match info["requested_formats"].as_array() {
            Some(formats) => formats.as_slice(),
            None => &single,
        };
        let sizes: Vec<Option<f64>> = formats
            .iter()
            .map(|format| {
                ["filesize", "filesize_approx"]
                    .into_iter()
                    .find_map(|key| format[key].as_f64())
                    .filter(|size| *size > 0.0)
            })
            .collect();
        let all_known = sizes.iter().all(Option::is_some);
        let parts = formats
            .iter()
            .zip(sizes)
            .map(|(format, size)| {
                let id = format["format_id"].as_str().unwrap_or_default().to_owned();
                // Video is usually much larger than audio.
                let guess = if format["vcodec"] == "none" { 1.0 } else { 9.0 };
                (id, size.filter(|_| all_known).unwrap_or(guess), 0.0)
            })
            .collect();
        Self { parts }
    }

    /// Returns the fraction of everything, or `None` for other files, such as subtitles.
    fn update(&mut self, format: &str, state: &Value) -> Option<f64> {
        let number = |key: &str| state[key].as_f64().filter(|number| *number > 0.0);
        let part = self.parts.iter_mut().find(|part| part.0 == format)?;
        part.2 = if state["status"] == "finished" {
            1.0
        } else {
            let of = |done, total| Some(number(done).unwrap_or(0.0) / number(total)?);
            of("downloaded_bytes", "total_bytes")
                .or_else(|| of("fragment_index", "fragment_count"))
                .or_else(|| of("downloaded_bytes", "total_bytes_estimate"))?
                .min(1.0)
        };
        let total: f64 = self.parts.iter().map(|part| part.1).sum();
        Some(self.parts.iter().map(|part| part.1 * part.2).sum::<f64>() / total)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn adds_up_the_progress_of_video_and_audio() {
        let mut progress = Progress::new(&json!({ "requested_formats": [
            { "format_id": "v", "filesize": 300 },
            { "format_id": "a", "filesize_approx": 100 },
        ]}));
        let half = json!({ "status": "downloading", "downloaded_bytes": 5, "total_bytes": 10 });
        assert_eq!(progress.update("v", &half), Some(0.375));
        assert_eq!(
            progress.update("v", &json!({ "status": "finished" })),
            Some(0.75)
        );
        assert_eq!(progress.update("NA", &half), None);
        let fragments = json!({ "fragment_index": 1, "fragment_count": 2 });
        assert_eq!(progress.update("a", &fragments), Some(0.875));
    }
}

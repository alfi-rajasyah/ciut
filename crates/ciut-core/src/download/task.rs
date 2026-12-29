use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde_json::Value;

use super::{
    Container, DownloadError, Source,
    folder::WorkFolder,
    inspect::{is_language, is_live, title},
    public::limit_formats,
    yt_dlp,
};
use crate::{
    Context, Destination, Error, Job, OutputFile, Result, Task, Tool, ToolState, job::Next,
    output::safe_stem,
};

/// Speed that changes all the time is hard to read.
const SPEED_INTERVAL: Duration = Duration::from_millis(500);
/// yt-dlp still has to join the parts after the last byte arrived.
const DOWNLOAD_SHARE: f64 = 0.98;
/// The same if another step follows. Nobody knows how long that takes.
const DOWNLOAD_SHARE_WITH_NEXT: f64 = 0.5;
/// Name of all files in the work folder.
const MEDIA: &str = "media";
/// Leaves room for a language and a number in the longest possible file name.
const MAX_TITLE_BYTES: usize = 180;

/// Saves one video, or only its audio.
///
/// A download that failed or was cancelled leaves a hidden folder in the output folder. The same
/// download continues from there within 7 days.
#[derive(Clone, Debug)]
pub struct Download {
    pub source: Source,
    pub format: Format,
    pub subtitles: Option<Subtitles>,
    pub thumbnail: Option<Placement>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Subtitles {
    /// From [`Subtitle::language`](super::Subtitle::language). A missing language is a warning,
    /// not an error.
    pub languages: Vec<String>,
    pub placement: Placement,
}

/// Where subtitles or a thumbnail go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Placement {
    /// SRT or JPG files beside the result.
    #[default]
    Separate,
    /// Inside the result. Only a video can hold subtitles, and WebM cannot hold a thumbnail.
    Embedded,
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

    fn arguments(self, public_only: bool) -> Vec<String> {
        let list = |arguments: &[&str]| arguments.iter().map(|&text| text.to_owned()).collect();
        let limit = |selection: &str| {
            if public_only {
                limit_formats(selection)
            } else {
                selection.to_owned()
            }
        };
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
                    &limit(select),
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
                    &limit("ba/b"),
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

/// Creates the job for a downloaded file.
type NextJob = Box<dyn Fn(PathBuf) -> Result<Job> + Send>;

impl Download {
    pub fn new(source: impl Into<Source>, format: Format) -> Self {
        Self {
            source: source.into(),
            format,
            subtitles: None,
            thumbnail: None,
        }
    }

    /// The first output is the video or audio. `destination` must be a folder, or a file if there
    /// is only one output.
    pub fn job(self, destination: Destination) -> Result<Job> {
        self.create_job(destination, None)
    }

    /// Downloads and then processes the file in the same job, for example with
    /// `|file| compress(file, mode, Destination::BesideInput)`. The destination of that job is
    /// ignored.
    ///
    /// Saves only the processed file. If processing fails or does not make the file smaller, the
    /// job saves the download instead and sends a warning.
    pub fn job_then(
        self,
        destination: Destination,
        next: impl Fn(PathBuf) -> Result<Job> + Send + 'static,
    ) -> Result<Job> {
        // Creating a job does not read the file, so this finds wrong options before the download.
        next(format!("media.{}", self.format.extension()).into())?;
        self.create_job(destination, Some(Box::new(next)))
    }

    fn create_job(self, destination: Destination, next: Option<NextJob>) -> Result<Job> {
        let problem = self.problem(&destination);
        match problem {
            Some(problem) => Err(Error::InvalidOptions(problem.into())),
            None => Ok(Job::new(
                DownloadTask {
                    download: self,
                    next,
                },
                Vec::new(),
                destination,
            )),
        }
    }

    fn problem(&self, destination: &Destination) -> Option<&'static str> {
        let subtitles = self.subtitles.as_ref();
        let is = |wanted| {
            (
                subtitles.is_some_and(|subtitles| subtitles.placement == wanted),
                self.thumbnail == Some(wanted),
            )
        };
        let (separate_subtitles, separate_thumbnail) = is(Placement::Separate);
        let (embedded_subtitles, embedded_thumbnail) = is(Placement::Embedded);
        let is_webm = self.format.extension() == Container::Webm.extension();
        if matches!(destination, Destination::BesideInput | Destination::InPlace) {
            Some("choose a folder for the download")
        } else if matches!(destination, Destination::File(_))
            && (separate_subtitles || separate_thumbnail)
        {
            Some("choose a folder to save more than one file")
        } else if subtitles.is_some_and(|subtitles| {
            subtitles.languages.is_empty()
                || !subtitles.languages.iter().all(|text| is_language(text))
        }) {
            Some("choose at least one valid subtitle language")
        } else if embedded_subtitles && matches!(self.format, Format::Audio(_)) {
            Some("an audio file cannot hold subtitles")
        } else if embedded_thumbnail && is_webm {
            Some("a WebM file cannot hold a thumbnail")
        } else {
            None
        }
    }

    fn extra_arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        let mut add = |list: &[&str]| arguments.extend(list.iter().map(|&text| text.to_owned()));
        if let Some(subtitles) = &self.subtitles {
            add(&["--write-subs", "--write-auto-subs"]);
            add(&[&format!("--sub-langs={}", subtitles.languages.join(","))]);
            add(&["--convert-subs", self.subtitle_extension()]);
            if subtitles.placement == Placement::Embedded {
                add(&["--embed-subs"]);
            }
        }
        if let Some(placement) = self.thumbnail {
            add(&["--write-thumbnail", "--convert-thumbnails", "jpg"]);
            if placement == Placement::Embedded {
                add(&["--embed-thumbnail"]);
            }
        }
        arguments
    }

    fn subtitle_extension(&self) -> &'static str {
        match (&self.subtitles, self.format) {
            // WebM holds no other type.
            (
                Some(Subtitles {
                    placement: Placement::Embedded,
                    ..
                }),
                Format::Video {
                    container: Container::Webm,
                    ..
                },
            ) => "vtt",
            _ => "srt",
        }
    }

    /// Collects the separate files, and warns about everything that the site did not have.
    fn extras(&self, cx: &Context<'_>, folder: &Path, title: &str) -> Result<Vec<OutputFile>> {
        let mut outputs = Vec::new();
        if let Some(subtitles) = &self.subtitles {
            let extension = self.subtitle_extension();
            for language in &subtitles.languages {
                let file = folder.join(format!("{MEDIA}.{language}.{extension}"));
                if !file.exists() {
                    cx.warn(format!("no subtitles in this language: {language}"));
                } else if subtitles.placement == Placement::Separate {
                    let mut output = cx.create_named(&format!("{title}.{language}"), extension)?;
                    output.take(&file)?;
                    outputs.push(output);
                }
            }
        }
        if let Some(placement) = self.thumbnail {
            let file = folder.join(format!("{MEDIA}.jpg"));
            if !file.exists() {
                cx.warn("the site has no usable thumbnail");
            } else if placement == Placement::Separate {
                let mut output = cx.create_named(title, "jpg")?;
                output.take(&file)?;
                outputs.push(output);
            }
        }
        Ok(outputs)
    }

    fn fetch(&self, cx: &Context<'_>, folder: &Path, share: f64) -> Result<Fetched> {
        let mut command = yt_dlp::command();
        command
            // Relative names, because yt-dlp gives characters such as % and : in a path a meaning.
            .current_dir(folder)
            .args(["--output", &format!("{MEDIA}.%(ext)s")])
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
            .args(self.format.arguments(self.source.public_only))
            .args(self.extra_arguments());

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
                        cx.progress((fraction * share) as f32);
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

struct DownloadTask {
    download: Download,
    next: Option<NextJob>,
}

impl Task for DownloadTask {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        if Tool::Ffmpeg.check() == ToolState::Missing {
            return Err(Error::EngineMissing(Tool::Ffmpeg));
        }
        let Download {
            source,
            format,
            subtitles,
            thumbnail,
        } = &self.download;
        let folder = WorkFolder::open(cx.folder(), &(source, format, subtitles, thumbnail))?;
        let result = self.run_in(cx, folder.path());
        match &result {
            Ok(_) => folder.delete(),
            Err(_) => folder.keep(),
        }
        result
    }
}

impl DownloadTask {
    fn run_in(&self, cx: &Context<'_>, folder: &Path) -> Result<Vec<OutputFile>> {
        let share = match self.next {
            Some(_) => DOWNLOAD_SHARE_WITH_NEXT,
            None => DOWNLOAD_SHARE,
        };
        let Fetched { title, media } = self.download.fetch(cx, folder, share)?;
        let extension = self.download.format.extension();
        if media.extension().and_then(|text| text.to_str()) != Some(extension) {
            return Err(DownloadError::FormatUnavailable.into());
        }
        let title = &title[..title.floor_char_boundary(MAX_TITLE_BYTES)];

        let mut outputs = match &self.next {
            Some(next) => process(cx, next, &media, title, share as f32)?,
            None => Vec::new(),
        };
        if outputs.is_empty() {
            let mut output = cx.create_named(title, extension)?;
            output.take(&media)?;
            outputs.push(output);
        }
        outputs.extend(self.download.extras(cx, folder, title)?);
        Ok(outputs)
    }
}

/// Returns nothing if the download itself is the best result.
fn process(
    cx: &Context<'_>,
    next: &NextJob,
    media: &Path,
    title: &str,
    start: f32,
) -> Result<Vec<OutputFile>> {
    // The outputs are named after a file, so give the title an extension that they can drop.
    let name = PathBuf::from(format!("{}.media", safe_stem(title)));
    match next(media.to_owned()).and_then(|job| cx.run_next(&job, &name, start)) {
        Ok(Next::Done(outputs)) => Ok(outputs),
        Ok(Next::NotSmaller) => {
            cx.warn("the download is already small, so it was saved without changes");
            Ok(Vec::new())
        }
        Err(Error::Cancelled) => Err(Error::Cancelled),
        // A stop can look like another error, such as a killed process.
        Err(error) => {
            cx.check_cancelled()?;
            cx.warn(format!("saved the download without changes: {error}"));
            Ok(Vec::new())
        }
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

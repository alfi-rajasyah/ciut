use std::{num::NonZeroUsize, path::PathBuf, process::ExitCode, time::Duration};

use ciut_core::{
    CancelToken, Config, Destination, Error, Log, Outcome, Preset, Result,
    download::{
        AudioFormat, Container, Download, DownloadUrl, Format, Found, Placement, Playlist,
        REMINDER, Source, Subtitles, Video, inspect,
    },
    format_size,
};
use serde_json::{Map, Value, json};

use crate::{
    exit,
    run::{self, Interrupt, Item, Options, error_json, print_line, printable},
};

const ACTION: &str = "download";

#[derive(clap::Args)]
pub struct Args {
    #[arg(required = true, value_name = "URL", value_parser = DownloadUrl::parse)]
    urls: Vec<DownloadUrl>,

    /// Show what is available, and save nothing
    #[arg(long)]
    info: bool,

    /// Highest resolution, such as 1080p
    #[arg(short, long, value_name = "RESOLUTION", value_parser = parse_quality)]
    quality: Option<u32>,

    /// mp4, webm, or mkv for video, and mp3, aac, or opus for audio
    #[arg(short, long, value_parser = parse_format)]
    format: Option<Format>,

    /// Save only the sound, as MP3 unless --format is given
    #[arg(long, conflicts_with = "quality")]
    audio_only: bool,

    /// Videos of a playlist, such as 1,3-5 or all
    #[arg(long, value_name = "LIST", value_parser = Selection::parse)]
    items: Option<Selection>,

    /// Languages of the subtitles, such as en,id
    #[arg(long, value_name = "LANGUAGES", value_delimiter = ',')]
    subs: Vec<String>,

    /// Save the thumbnail too
    #[arg(long)]
    thumbnail: bool,

    /// Put the subtitles and the thumbnail inside the file, not beside it
    #[arg(long)]
    embed: bool,

    /// Compress the download and save only the smaller file. Add =light, =balanced, or =max to
    /// choose the preset
    #[arg(long, value_name = "PRESET", num_args = 0..=1, require_equals = true)]
    compress: Option<Option<Preset>>,

    /// Save in this folder. Without it, Ciut uses the configured folder or the current one
    #[arg(long, value_name = "FOLDER")]
    out: Option<PathBuf>,

    /// Save as this file, only for a single video
    #[arg(short, long, value_name = "FILE", conflicts_with = "out")]
    output: Option<PathBuf>,

    /// Number of downloads at the same time
    #[arg(short, long, value_name = "N")]
    jobs: Option<NonZeroUsize>,

    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

/// One chosen video.
struct Choice {
    url: DownloadUrl,
    title: String,
    source: Source,
}

pub fn run(mut args: Args, config: &Config, log: &Log) -> ExitCode {
    // The same address twice would only fail, because the first download is still running.
    let mut urls: Vec<DownloadUrl> = Vec::new();
    for url in std::mem::take(&mut args.urls) {
        if !urls.contains(&url) {
            urls.push(url);
        }
    }
    let format = match args.chosen_format() {
        Ok(format) => format,
        Err(message) => return invalid(message),
    };
    let destination = match (&args.output, &args.out) {
        (Some(file), _) => Destination::File(file.clone()),
        (None, Some(folder)) => Destination::Folder(folder.clone()),
        (None, None) => {
            Destination::Folder(config.output_dir.clone().unwrap_or_else(|| ".".into()))
        }
    };
    let preset = args.compress.map(|preset| preset.unwrap_or(config.preset));
    let create_job = |source: Source| {
        let download = args.download(source, format);
        match preset {
            Some(preset) => download.job_then(destination.clone(), move |file| {
                ciut_core::compress(file, preset, Destination::BesideInput)
            }),
            None => download.job(destination.clone()),
        }
    };
    // Finds wrong options before the first slow step.
    if let Err(error @ (Error::InvalidOptions(_) | Error::OutputExists)) =
        create_job(urls[0].clone().into())
    {
        return invalid(&error.to_string());
    }

    let interrupt = Interrupt::listen();
    if args.info {
        return show_info(&urls, args.json, &interrupt.token, log);
    }
    if !config.download_reminder_seen {
        eprintln!("{REMINDER}");
        // If this fails, the reminder only appears again.
        let _ = Config::update(|config| config.download_reminder_seen = true);
    }

    let mut items = Vec::new();
    for url in urls {
        match args.choose(&url, &interrupt.token) {
            Ok(Some(choices)) => items.extend(choices.into_iter().map(|choice| {
                let mut json = identity(&choice.url);
                json.insert("title".into(), choice.title.clone().into());
                Item {
                    label: choice.title,
                    json,
                    job: create_job(choice.source),
                }
            })),
            Ok(None) => return ExitCode::from(exit::INVALID_ARGUMENTS),
            Err(error) => items.push(Item {
                label: url.as_str().into(),
                json: identity(&url),
                job: Err(error),
            }),
        }
    }
    if args.output.is_some() && items.len() > 1 {
        return invalid("--output needs a single video, use --out for a folder");
    }
    let options = Options {
        action: ACTION,
        workers: args.jobs.unwrap_or(config.workers()),
        json: args.json,
    };
    run::run(items, &options, interrupt, log)
}

fn invalid(message: &str) -> ExitCode {
    eprintln!("ciut: {message}");
    ExitCode::from(exit::INVALID_ARGUMENTS)
}

fn identity(url: &DownloadUrl) -> Map<String, Value> {
    Map::from_iter([("url".into(), url.as_str().into())])
}

impl Args {
    fn chosen_format(&self) -> Result<Format, &'static str> {
        let from_name = self
            .output
            .as_ref()
            .and_then(|path| path.extension()?.to_str())
            .and_then(|extension| parse_format(extension).ok());
        let format = match (self.format.or(from_name), self.audio_only) {
            (Some(Format::Video { .. }), true) => {
                return Err("--audio-only needs an audio format: mp3, aac, or opus");
            }
            (Some(format), _) => format,
            (None, true) => Format::Audio(AudioFormat::default()),
            (None, false) => Format::default(),
        };
        if from_name.is_some_and(|name| name != format) {
            return Err("the name of the output file does not fit --format");
        }
        match format {
            Format::Video { container, .. } => Ok(Format::Video {
                container,
                max_resolution: self.quality,
            }),
            Format::Audio(_) if self.quality.is_some() => {
                Err("--quality is only for video formats")
            }
            Format::Audio(_) => Ok(format),
        }
    }

    fn download(&self, source: Source, format: Format) -> Download {
        let placement = if self.embed {
            Placement::Embedded
        } else {
            Placement::Separate
        };
        let mut download = Download::new(source, format);
        if !self.subs.is_empty() {
            download.subtitles = Some(Subtitles {
                languages: self.subs.clone(),
                placement,
            });
        }
        download.thumbnail = self.thumbnail.then_some(placement);
        download
    }

    /// Finds the videos at an address. `None` if the user must choose from a playlist first, after
    /// a message about it.
    fn choose(&self, url: &DownloadUrl, cancel: &CancelToken) -> Result<Option<Vec<Choice>>> {
        cancel_check(cancel)?;
        let playlist = match inspect(url, cancel)? {
            Found::Video(video) => {
                return Ok(Some(vec![Choice {
                    url: url.clone(),
                    title: video.title,
                    source: video.source,
                }]));
            }
            Found::Playlist(playlist) => playlist,
        };
        let count = playlist.entries.len();
        let Some(selection) = &self.items else {
            eprintln!(
                "ciut: this is a playlist with {count} videos, choose with --items 1,3-5 or \
                 --items all, and see them with --info"
            );
            return Ok(None);
        };
        if let Some(missing) = selection.first_missing(count) {
            eprintln!("ciut: the playlist has no video {missing}, only {count} videos");
            return Ok(None);
        }
        let choices = playlist
            .entries
            .into_iter()
            .zip(1..)
            .filter(|(_, position)| selection.contains(*position))
            .map(|(entry, _)| Choice {
                url: url.clone(),
                title: entry.title,
                source: entry.source,
            })
            .collect();
        Ok(Some(choices))
    }
}

fn cancel_check(cancel: &CancelToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// Accepts `1080p` and `1080`.
fn parse_quality(text: &str) -> Result<u32, &'static str> {
    text.strip_suffix(['p', 'P'])
        .unwrap_or(text)
        .parse()
        .ok()
        .filter(|resolution| *resolution > 0)
        .ok_or("expected a resolution such as 1080p")
}

fn parse_format(text: &str) -> Result<Format, &'static str> {
    let text = text.to_ascii_lowercase();
    let video = Container::ALL
        .into_iter()
        .find(|container| container.extension() == text)
        .map(|container| Format::Video {
            container,
            max_resolution: None,
        });
    let audio = || {
        AudioFormat::ALL
            .into_iter()
            .find(|format| {
                format.extension() == text || (*format == AudioFormat::Aac && text == "aac")
            })
            .map(Format::Audio)
    };
    video
        .or_else(audio)
        .ok_or("expected mp4, webm, mkv, mp3, aac, or opus")
}

/// Positions in a playlist, from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Selection {
    All,
    Ranges(Vec<(usize, usize)>),
}

impl Selection {
    fn parse(text: &str) -> Result<Self, &'static str> {
        const ERROR: &str = "expected numbers such as 1,3-5, or all";
        if text.trim().eq_ignore_ascii_case("all") {
            return Ok(Self::All);
        }
        let number = |text: &str| text.trim().parse::<usize>().map_err(|_| ERROR);
        text.split(',')
            .map(|part| {
                let (first, last) = part.split_once('-').unwrap_or((part, part));
                let (first, last) = (number(first)?, number(last)?);
                if first == 0 || first > last {
                    return Err(ERROR);
                }
                Ok((first, last))
            })
            .collect::<Result<_, _>>()
            .map(Self::Ranges)
    }

    fn contains(&self, position: usize) -> bool {
        match self {
            Self::All => true,
            Self::Ranges(ranges) => ranges
                .iter()
                .any(|(first, last)| (*first..=*last).contains(&position)),
        }
    }

    fn first_missing(&self, count: usize) -> Option<usize> {
        match self {
            Self::All => None,
            Self::Ranges(ranges) => ranges
                .iter()
                .map(|(_, last)| *last)
                .find(|last| *last > count),
        }
    }
}

fn show_info(urls: &[DownloadUrl], json: bool, cancel: &CancelToken, log: &Log) -> ExitCode {
    let mut results = Vec::new();
    let mut failures = 0;
    let mut engine_missing = false;
    for url in urls {
        let mut value = identity(url);
        match cancel_check(cancel).and_then(|()| inspect(url, cancel)) {
            Ok(found) if json => value.extend(info_json(&found)),
            Ok(Found::Video(video)) => print_video(&video),
            Ok(Found::Playlist(playlist)) => print_playlist(&playlist),
            Err(error) => {
                if !json {
                    eprintln!("{}: {error}", url.as_str());
                }
                value.insert("error".into(), error_json(&error));
                failures += 1;
                engine_missing = matches!(error, Error::EngineMissing(_));
                log.outcome(
                    ACTION,
                    &match error {
                        Error::Cancelled => Outcome::Cancelled,
                        error => Outcome::Failed(error),
                    },
                );
            }
        }
        results.push(value);
    }
    if json {
        print_line(&json!({ "found": results }).to_string());
    }
    ExitCode::from(if failures == 0 {
        0
    } else if failures < urls.len() {
        exit::PARTLY_FAILED
    } else if engine_missing {
        exit::ENGINE_MISSING
    } else {
        exit::FAILED
    })
}

fn print_video(video: &Video) {
    let size = |bytes: Option<u64>| {
        bytes.map_or("unknown size".into(), |bytes| {
            format!("about {}", format_size(bytes))
        })
    };
    print_line(&printable(&video.title));
    if let Some(duration) = video.duration {
        print_line(&format!("  length     {}", clock(duration)));
    }
    for quality in &video.qualities {
        print_line(&format!(
            "  {:<9}  {:<6} {}",
            quality.container.extension(),
            format!("{}p", quality.resolution),
            size(quality.bytes),
        ));
    }
    print_line(&format!("  audio      {}", size(video.audio_bytes)));
    let (automatic, made): (Vec<_>, Vec<_>) = video
        .subtitles
        .iter()
        .partition(|subtitle| subtitle.automatic);
    if !made.is_empty() {
        let languages: Vec<&str> = made.iter().map(|subtitle| &*subtitle.language).collect();
        print_line(&format!("  subtitles  {}", languages.join(", ")));
    }
    if !automatic.is_empty() {
        // Some sites translate into more than a hundred languages.
        print_line(&format!(
            "  subtitles  {} automatic languages, see --json",
            automatic.len()
        ));
    }
}

fn print_playlist(playlist: &Playlist) {
    print_line(&format!(
        "{}: {} videos",
        printable(&playlist.title),
        playlist.entries.len()
    ));
    for (entry, position) in playlist.entries.iter().zip(1..) {
        let duration = entry.duration.map(clock).unwrap_or_default();
        print_line(&format!(
            "{position:>5}  {duration:>8}  {}",
            printable(&entry.title)
        ));
    }
}

/// Such as `3:25` or `1:02:03`.
fn clock(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn info_json(found: &Found) -> Map<String, Value> {
    let seconds = |duration: Option<Duration>| duration.map(|duration| duration.as_secs_f64());
    let value = match found {
        Found::Video(video) => json!({
            "type": "video",
            "title": video.title,
            "seconds": seconds(video.duration),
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
        }),
        Found::Playlist(playlist) => json!({
            "type": "playlist",
            "title": playlist.title,
            "entries": playlist.entries.iter().zip(1..).map(|(entry, position)| json!({
                "item": position,
                "title": entry.title,
                "seconds": seconds(entry.duration),
            })).collect::<Vec<_>>(),
        }),
    };
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_selection() {
        let selection = Selection::parse("1, 3-5").unwrap();
        let chosen: Vec<usize> = (1..=7).filter(|item| selection.contains(*item)).collect();
        assert_eq!(chosen, [1, 3, 4, 5]);
        assert_eq!(selection.first_missing(4), Some(5));
        assert_eq!(Selection::parse("ALL"), Ok(Selection::All));
        for wrong in ["", "0", "5-3", "1,,2", "a", "-3"] {
            assert!(Selection::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn writes_a_duration() {
        assert_eq!(clock(Duration::from_secs(205)), "3:25");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }
}

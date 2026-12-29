use std::{
    path::{Path, PathBuf},
    str::FromStr,
};

use axum::http::StatusCode;
use ciut_core::{
    Destination, FileKind, Job, Mode, Preset,
    av::{ConvertAudio, ConvertVideo, TimeRange, ToGif, Trim, parse_time},
    compress,
    image::Edit,
    parse_size,
};
use serde::Deserialize;

use crate::error::Refused;

type Result<T> = std::result::Result<T, Refused>;

/// What the browser asks for, with the values of the form as the user typed them.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Action {
    Compress {
        preset: String,
    },
    CompressToSize {
        size: String,
        keep_smallest: bool,
    },
    CompressLossless,
    ConvertVideo {
        format: String,
    },
    SaveAudio {
        format: String,
    },
    Trim {
        start: String,
        end: String,
        fast: bool,
    },
    ToGif {
        start: String,
        end: String,
        width: String,
        fps: String,
    },
    Resize {
        new_size: String,
    },
    ConvertImage {
        format: String,
    },
    Rotate {
        degrees: String,
    },
    Crop {
        part: String,
    },
    RemoveMetadata,
}

impl Action {
    /// The names of the actions that work on this file. Only looks at its name.
    pub fn names_for(file: &Path) -> Vec<&'static str> {
        let extension = file.extension().unwrap_or_default();
        let has = |list: &[&str]| list.iter().any(|other| extension == *other);
        // Creating a job does not read the file.
        let new_job = || (file.to_owned(), Destination::BesideInput);
        let (input, output) = new_job();
        let can_compress = compress(input, Preset::default(), output).is_ok();
        let (input, output) = new_job();
        let is_image = Edit::default().job(input, output).is_ok();
        let is_video = FileKind::from_path(file) == Some(FileKind::Video);
        let has_sound = is_video || FileKind::from_path(file) == Some(FileKind::Audio);
        let lossless = has(&["pdf", "png", "webp", "wav", "flac"]);
        [
            ("compress", can_compress),
            ("compress-to-size", can_compress),
            ("compress-lossless", lossless),
            ("convert-video", is_video),
            ("save-audio", has_sound),
            ("trim", has_sound),
            ("to-gif", is_video),
            ("resize", is_image),
            ("convert-image", is_image),
            ("rotate", is_image),
            ("crop", is_image),
            ("remove-metadata", is_image),
        ]
        .into_iter()
        .filter_map(|(name, works)| works.then_some(name))
        .collect()
    }

    /// The name in the CLI and the log.
    pub fn id(&self) -> &'static str {
        match self {
            Self::Compress { .. } | Self::CompressToSize { .. } | Self::CompressLossless => {
                "compress"
            }
            Self::ConvertVideo { .. } | Self::ConvertImage { .. } => "convert",
            Self::SaveAudio { .. } => "audio",
            Self::Trim { .. } => "trim",
            Self::ToGif { .. } => "gif",
            Self::Resize { .. } => "resize",
            Self::Rotate { .. } => "rotate",
            Self::Crop { .. } => "crop",
            Self::RemoveMetadata => "remove-metadata",
        }
    }

    pub fn job(&self, input: PathBuf, destination: Destination) -> Result<Job> {
        let edit = Edit::default();
        let edit = match self {
            Self::Compress { preset } => {
                let mode = Mode::Preset(choice(preset)?);
                return Ok(compress(input, mode, destination)?);
            }
            Self::CompressToSize {
                size,
                keep_smallest,
            } => {
                let mode = Mode::Target {
                    bytes: parse_size(size).map_err(|error| invalid("invalid_size", error))?,
                    keep_smallest: *keep_smallest,
                };
                return Ok(compress(input, mode, destination)?);
            }
            Self::CompressLossless => return Ok(compress(input, Mode::Lossless, destination)?),
            Self::ConvertVideo { format } => {
                let format = choice(format)?;
                let codec = None;
                return Ok(ConvertVideo { format, codec }.job(input, destination)?);
            }
            Self::SaveAudio { format } => {
                let format = choice(format)?;
                let bitrate = None;
                return Ok(ConvertAudio { format, bitrate }.job(input, destination)?);
            }
            Self::Trim { start, end, fast } => {
                let range = range(start, end)?;
                if range == TimeRange::default() {
                    return Err(invalid("no_range", "enter a start or an end"));
                }
                let fast = *fast;
                return Ok(Trim { range, fast }.job(input, destination)?);
            }
            Self::ToGif {
                start,
                end,
                width,
                fps,
            } => {
                let task = ToGif {
                    range: range(start, end)?,
                    width: choice(width)?,
                    fps: choice(fps)?,
                };
                return Ok(task.job(input, destination)?);
            }
            Self::Resize { new_size } => Edit {
                resize: Some(typed("invalid_new_size", new_size)?),
                ..edit
            },
            Self::ConvertImage { format } => Edit {
                format: Some(choice(format)?),
                ..edit
            },
            Self::Rotate { degrees } => Edit {
                rotate: Some(choice(degrees)?),
                ..edit
            },
            Self::Crop { part } => Edit {
                crop: Some(typed("invalid_crop", part)?),
                ..edit
            },
            Self::RemoveMetadata => Edit {
                strip_metadata: true,
                ..edit
            },
        };
        Ok(edit.job(input, destination)?)
    }
}

fn invalid(code: &'static str, message: impl ToString) -> Refused {
    Refused::new(StatusCode::BAD_REQUEST, code, message.to_string())
}

/// A value that the page offers, so the user cannot type a wrong one.
fn choice<T: FromStr<Err: ToString>>(text: &str) -> Result<T> {
    text.parse()
        .map_err(|error: T::Err| invalid("invalid_options", error))
}

/// Accepts `800 x 600` too.
fn typed<T: FromStr<Err: ToString>>(code: &'static str, text: &str) -> Result<T> {
    text.replace(' ', "")
        .to_lowercase()
        .parse()
        .map_err(|error: T::Err| invalid(code, error))
}

/// An empty start or end means that of the file.
fn range(start: &str, end: &str) -> Result<TimeRange> {
    let time = |text: &str| match text.trim() {
        "" => Ok(None),
        text => parse_time(text)
            .map(Some)
            .map_err(|error| invalid("invalid_time", error)),
    };
    let (start, end) = (time(start)?.unwrap_or_default(), time(end)?);
    if end.is_some_and(|end| end <= start) {
        return Err(invalid(
            "end_before_start",
            "the end must be after the start",
        ));
    }
    Ok(TimeRange { start, end })
}

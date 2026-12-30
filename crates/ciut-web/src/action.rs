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
    pdf::{
        self, FromImages, Merge, Organize, Pages, Password, Protect, Split, SplitBy, StripMetadata,
        ToImages, Unlock,
    },
};
use serde::Deserialize;

use crate::error::Refused;

type Result<T> = std::result::Result<T, Refused>;

/// What the browser asks for, with the values of the form as the user typed them.
#[derive(Deserialize)]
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
    MergePdf,
    SplitPdf {
        by: String,
        value: String,
    },
    KeepPages {
        pages: String,
    },
    DeletePages {
        pages: String,
    },
    RotatePages {
        /// Empty for all pages.
        rotate_pages: String,
        degrees: String,
    },
    LockPdf {
        new_password: String,
        allow_print: bool,
        allow_copy: bool,
    },
    UnlockPdf,
    ToImages {
        /// Empty for all pages.
        image_pages: String,
        format: String,
        dpi: String,
    },
    ToPdf {
        paper: Paper,
        orientation: Orientation,
        margin: String,
    },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Paper {
    A4,
    Image,
    A3,
    A5,
    Letter,
    Legal,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Orientation {
    Auto,
    Portrait,
    Landscape,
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
        let is_pdf = is_pdf(file);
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
            ("remove-metadata", is_image || is_pdf),
            ("merge-pdf", is_pdf),
            ("split-pdf", is_pdf),
            ("keep-pages", is_pdf),
            ("delete-pages", is_pdf),
            ("rotate-pages", is_pdf),
            ("lock-pdf", is_pdf),
            ("unlock-pdf", is_pdf),
            ("to-images", is_pdf),
            ("to-pdf", is_image),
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
            Self::MergePdf => "merge",
            Self::SplitPdf { .. } => "split",
            Self::KeepPages { .. } | Self::DeletePages { .. } | Self::RotatePages { .. } => "pages",
            Self::LockPdf { .. } => "lock",
            Self::UnlockPdf => "unlock",
            Self::ToImages { .. } => "to-images",
            Self::ToPdf { .. } => "to-pdf",
        }
    }

    /// There is one input, unless the action joins them. The password opens protected PDFs.
    pub fn job(
        &self,
        mut inputs: Vec<PathBuf>,
        password: Option<Password>,
        destination: Destination,
    ) -> Result<Job> {
        if matches!(self, Self::MergePdf) {
            if inputs.len() < 2 || !inputs.iter().all(|input| is_pdf(input)) {
                return Err(invalid("invalid_options", "choose at least two PDFs"));
            }
            // A file without a password ignores it.
            let passwords = vec![password; inputs.len()];
            return Ok(Merge { passwords }.job(inputs, destination));
        }
        if let Self::ToPdf {
            paper,
            orientation,
            margin,
        } = self
        {
            let is_image = |input: &PathBuf| {
                let job = Edit::default().job(input.clone(), Destination::BesideInput);
                job.is_ok()
            };
            if inputs.is_empty() || !inputs.iter().all(is_image) {
                return Err(invalid("invalid_options", "choose images"));
            }
            let task = FromImages {
                paper: match paper {
                    Paper::A4 => pdf::Paper::A4,
                    Paper::Image => pdf::Paper::Image,
                    Paper::A3 => pdf::Paper::A3,
                    Paper::A5 => pdf::Paper::A5,
                    Paper::Letter => pdf::Paper::Letter,
                    Paper::Legal => pdf::Paper::Legal,
                },
                orientation: match orientation {
                    Orientation::Auto => pdf::Orientation::Auto,
                    Orientation::Portrait => pdf::Orientation::Portrait,
                    Orientation::Landscape => pdf::Orientation::Landscape,
                },
                margin: f64::from(choice::<u8>(margin)?),
            };
            return Ok(task.job(inputs, destination));
        }
        let input = match (inputs.pop(), inputs.is_empty()) {
            (Some(input), true) => input,
            _ => return Err(invalid("invalid_options", "choose one file")),
        };
        if is_pdf(&input) {
            return self.pdf_job(input, password, destination);
        }
        if let Some(mode) = self.mode()? {
            return Ok(compress(input, mode, destination)?);
        }
        let edit = Edit::default();
        let edit = match self {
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
            _ => return Err(ciut_core::Error::Unsupported.into()),
        };
        Ok(edit.job(input, destination)?)
    }

    fn pdf_job(
        &self,
        input: PathBuf,
        password: Option<Password>,
        destination: Destination,
    ) -> Result<Job> {
        let edit = match self {
            Self::SplitPdf { by, value } => {
                let by = match by.as_str() {
                    "every" => SplitBy::Every(
                        value
                            .trim()
                            .parse()
                            .ok()
                            .filter(|count| *count > 0)
                            .ok_or_else(|| invalid("invalid_page_count", "enter a number"))?,
                    ),
                    _ => SplitBy::Ranges(pages(value)?),
                };
                return Ok(Split { by, password }.job(input, destination));
            }
            Self::RemoveMetadata => return Ok(StripMetadata { password }.job(input, destination)),
            Self::LockPdf {
                new_password,
                allow_print,
                allow_copy,
            } => {
                let task = Protect {
                    allow_print: *allow_print,
                    allow_copy: *allow_copy,
                    current: password,
                    ..Protect::new(some_password(new_password)?)
                };
                return Ok(task.job(input, destination));
            }
            Self::UnlockPdf => {
                let password =
                    password.ok_or_else(|| invalid("no_password", "enter a password"))?;
                return Ok(Unlock { password }.job(input, destination));
            }
            Self::ToImages {
                image_pages,
                format,
                dpi,
            } => {
                let pages = match image_pages.trim() {
                    "" => None,
                    text => Some(pages(text)?),
                };
                let task = ToImages {
                    pages,
                    format: choice(format)?,
                    dpi: choice(dpi)?,
                    password,
                    ..ToImages::default()
                };
                return Ok(task.job(input, destination));
            }
            Self::KeepPages { pages } => pdf::Edit::Keep(self::pages(pages)?),
            Self::DeletePages { pages } => pdf::Edit::Delete(self::pages(pages)?),
            Self::RotatePages {
                rotate_pages,
                degrees,
            } => {
                let all = rotate_pages.trim().is_empty();
                let pages = pages(if all { "1-" } else { rotate_pages })?;
                pdf::Edit::Rotate(pages, choice(degrees)?)
            }
            _ => {
                let mode = self.mode()?.ok_or(ciut_core::Error::Unsupported)?;
                let task = pdf::Compress {
                    mode,
                    password,
                    ..Default::default()
                };
                return Ok(task.job(input, destination));
            }
        };
        let edits = vec![edit];
        Ok(Organize { edits, password }.job(input, destination))
    }

    /// `None` if this does not compress.
    fn mode(&self) -> Result<Option<Mode>> {
        Ok(Some(match self {
            Self::Compress { preset } => Mode::Preset(choice(preset)?),
            Self::CompressToSize {
                size,
                keep_smallest,
            } => Mode::Target {
                bytes: parse_size(size).map_err(|error| invalid("invalid_size", error))?,
                keep_smallest: *keep_smallest,
            },
            Self::CompressLossless => Mode::Lossless,
            _ => return Ok(None),
        }))
    }
}

fn is_pdf(file: &Path) -> bool {
    FileKind::from_path(file) == Some(FileKind::Pdf)
}

/// An empty text is no password.
fn some_password(text: &str) -> Result<Password> {
    if text.is_empty() {
        return Err(invalid("no_password", "enter a password"));
    }
    Ok(Password::new(text))
}

fn pages(text: &str) -> Result<Pages> {
    text.parse()
        .map_err(|error| invalid("invalid_pages", error))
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

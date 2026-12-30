//! The actions that the user can run on files. An action appears only if an engine supports it.

use std::path::PathBuf;

use ciut_core::{
    Destination, Error, FileKind, Job, Mode, Preset, Result,
    av::{
        AudioFormat, ConvertAudio, ConvertVideo, TimeRange, ToGif, Trim, VideoFormat, parse_time,
    },
    compress,
    image::{Edit, Format, Rotate},
    parse_size,
    pdf::{
        self, EditMetadata, FromImages, Merge, Organize, Orientation, PageRange, Pages, Paper,
        Password, Protect, Split, SplitBy, StripMetadata, ToImages, Unlock,
    },
};

use crate::{browser::File, params::Param, text::Text};

const GIF_WIDTHS: [u32; 4] = [480, 320, 640, 800];
const GIF_WIDTH_NAMES: &[&str] = &["480 px", "320 px", "640 px", "800 px"];
const GIF_RATES: [u32; 4] = [12, 8, 15, 24];
const DPI: [u16; 4] = [150, 72, 300, 600];
const DPI_NAMES: &[&str] = &["150 DPI", "72 DPI", "300 DPI", "600 DPI"];
/// In the order of `papers` in the texts.
const PAPERS: [Paper; 6] = [
    Paper::A4,
    Paper::Image,
    Paper::A3,
    Paper::A5,
    Paper::Letter,
    Paper::Legal,
];
const MARGINS: [f64; 4] = [0.0, 5.0, 10.0, 20.0];
const MARGIN_NAMES: &[&str] = &["0 mm", "5 mm", "10 mm", "20 mm"];
const GIF_RATE_NAMES: &[&str] = &["12", "8", "15", "24"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Compress,
    CompressToSize,
    CompressLossless,
    ConvertVideo,
    SaveAudio,
    Trim,
    ToGif,
    Resize,
    ConvertImage,
    Rotate,
    Crop,
    RemoveMetadata,
    MergePdf,
    SplitPdf,
    KeepPages,
    DeletePages,
    RotatePages,
    Protect,
    Unlock,
    EditMetadata,
    ToImages,
    ToPdf,
}

#[derive(Clone)]
pub struct Options {
    pub preset: Preset,
    /// Replaces the original files. The user must confirm this each time.
    pub in_place: bool,
    pub output_dir: Option<PathBuf>,
}

/// An action with all its values.
#[derive(Clone)]
pub enum Run {
    /// With the preset of the options.
    Compress,
    /// To a size, or without loss.
    CompressWith(Mode),
    ConvertVideo(ConvertVideo),
    SaveAudio(ConvertAudio),
    Trim(Trim),
    ToGif(ToGif),
    EditImage(Edit),
    MergePdf,
    SplitPdf(SplitBy),
    EditPages(pdf::Edit),
    Protect(Protect),
    Unlock(Unlock),
    EditMetadata(EditMetadata),
    /// Of images and PDFs.
    StripMetadata,
    ToImages(ToImages),
    ToPdf(FromImages),
}

impl Run {
    /// Whether the result can take the place of the original.
    pub fn can_replace(&self) -> bool {
        match self {
            Self::Compress
            | Self::CompressWith(_)
            | Self::EditPages(_)
            | Self::Protect(_)
            | Self::Unlock(_)
            | Self::EditMetadata(_)
            | Self::StripMetadata => true,
            Self::EditImage(edit) => edit.format.is_none(),
            _ => false,
        }
    }

    /// Whether all files become one result.
    pub fn joins(&self) -> bool {
        matches!(self, Self::MergePdf | Self::ToPdf(_))
    }

    /// Only looks at the names of the files. There is one file, unless the action joins them.
    pub fn job(
        &self,
        files: &[File],
        options: &Options,
        password: Option<&Password>,
    ) -> Result<Job> {
        let destination = if options.in_place && self.can_replace() {
            Destination::InPlace
        } else if let Some(folder) = &options.output_dir {
            Destination::Folder(folder.clone())
        } else {
            Destination::BesideInput
        };
        let Some(file) = files.first() else {
            return Err(Error::Unsupported);
        };
        let input = file.path.clone();
        let compress = |mode: Mode| match password {
            Some(password) if file.kind == FileKind::Pdf => {
                let task = pdf::Compress {
                    mode,
                    password: Some(password.clone()),
                    ..Default::default()
                };
                Ok(task.job(input.clone(), destination.clone()))
            }
            _ => compress(input.clone(), mode, destination.clone()),
        };
        let password = password.cloned();
        match self.clone() {
            Self::Compress => compress(options.preset.into()),
            Self::CompressWith(mode) => compress(mode),
            Self::ConvertVideo(task) => task.job(input, destination),
            Self::SaveAudio(task) => task.job(input, destination),
            Self::Trim(task) => task.job(input, destination),
            Self::ToGif(task) => task.job(input, destination),
            Self::EditImage(task) => task.job(input, destination),
            Self::MergePdf => {
                // A file without a password ignores it.
                let passwords = vec![password; files.len()];
                let inputs = files.iter().map(|file| file.path.clone()).collect();
                Ok(Merge { passwords }.job(inputs, destination))
            }
            Self::SplitPdf(by) => Ok(Split { by, password }.job(input, destination)),
            Self::EditPages(edit) => {
                let edits = vec![edit];
                Ok(Organize { edits, password }.job(input, destination))
            }
            Self::Protect(task) => {
                let current = password;
                Ok(Protect { current, ..task }.job(input, destination))
            }
            // Another password, if the first one was wrong.
            Self::Unlock(task) => Ok(password
                .map_or(task, |password| Unlock { password })
                .job(input, destination)),
            Self::EditMetadata(task) => {
                Ok(EditMetadata { password, ..task }.job(input, destination))
            }
            Self::ToImages(task) => Ok(ToImages { password, ..task }.job(input, destination)),
            Self::ToPdf(task) => {
                let inputs = files.iter().map(|file| file.path.clone()).collect();
                Ok(task.job(inputs, destination))
            }
            Self::StripMetadata if file.kind == FileKind::Pdf => {
                Ok(StripMetadata { password }.job(input, destination))
            }
            Self::StripMetadata => Edit {
                strip_metadata: true,
                ..Edit::default()
            }
            .job(input, destination),
        }
    }
}

impl Action {
    pub const ALL: [Self; 22] = [
        Self::Compress,
        Self::CompressToSize,
        Self::CompressLossless,
        Self::ConvertVideo,
        Self::SaveAudio,
        Self::Trim,
        Self::ToGif,
        Self::Resize,
        Self::ConvertImage,
        Self::Rotate,
        Self::Crop,
        Self::RemoveMetadata,
        Self::MergePdf,
        Self::SplitPdf,
        Self::KeepPages,
        Self::DeletePages,
        Self::RotatePages,
        Self::Protect,
        Self::Unlock,
        Self::EditMetadata,
        Self::ToImages,
        Self::ToPdf,
    ];

    /// The actions that work on every one of these files.
    pub fn for_files(files: &[File]) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|action| action.supports_all(files))
            .collect()
    }

    fn min_files(self) -> usize {
        if self == Self::MergePdf { 2 } else { 1 }
    }

    pub fn name(self, text: &Text) -> &'static str {
        match self {
            Self::Compress => text.compress,
            Self::CompressToSize => text.compress_to_size,
            Self::CompressLossless => text.compress_lossless,
            Self::ConvertVideo => text.convert_video,
            Self::SaveAudio => text.save_audio,
            Self::Trim => text.trim,
            Self::ToGif => text.to_gif,
            Self::Resize => text.resize,
            Self::ConvertImage => text.convert_image,
            Self::Rotate => text.rotate,
            Self::Crop => text.crop,
            Self::RemoveMetadata => text.remove_metadata,
            Self::MergePdf => text.merge_pdf,
            Self::SplitPdf => text.split_pdf,
            Self::KeepPages => text.keep_pages,
            Self::DeletePages => text.delete_pages,
            Self::RotatePages => text.rotate_pages,
            Self::Protect => text.protect,
            Self::Unlock => text.unlock,
            Self::EditMetadata => text.edit_metadata,
            Self::ToImages => text.to_images,
            Self::ToPdf => text.to_pdf,
        }
    }

    /// The name in the CLI and the log.
    pub fn id(self) -> &'static str {
        match self {
            Self::Compress | Self::CompressToSize | Self::CompressLossless => "compress",
            Self::ConvertVideo | Self::ConvertImage => "convert",
            Self::SaveAudio => "audio",
            Self::Trim => "trim",
            Self::ToGif => "gif",
            Self::Resize => "resize",
            Self::Rotate => "rotate",
            Self::Crop => "crop",
            Self::RemoveMetadata => "strip",
            Self::MergePdf => "merge",
            Self::SplitPdf => "split",
            Self::KeepPages | Self::DeletePages | Self::RotatePages => "pages",
            Self::Protect => "lock",
            Self::Unlock => "unlock",
            Self::EditMetadata => "metadata",
            Self::ToImages => "to-images",
            Self::ToPdf => "to-pdf",
        }
    }

    /// The name in a saved preset. Unlike [`Action::id`], it is different for each action.
    pub fn key(self) -> &'static str {
        match self {
            Self::CompressToSize => "compress-to-size",
            Self::CompressLossless => "compress-lossless",
            Self::ConvertVideo => "convert-video",
            Self::ConvertImage => "convert-image",
            Self::KeepPages => "keep-pages",
            Self::DeletePages => "delete-pages",
            Self::RotatePages => "rotate-pages",
            _ => self.id(),
        }
    }

    /// Whether the user can save the values as a preset. A password must never be in a file.
    pub fn can_be_preset(self) -> bool {
        !matches!(self, Self::Protect | Self::Unlock)
    }

    /// Whether a smaller result is the goal, so that the saved size means something.
    pub fn is_compression(self) -> bool {
        matches!(
            self,
            Self::Compress | Self::CompressToSize | Self::CompressLossless
        )
    }

    pub fn supports_all(self, files: &[File]) -> bool {
        files.len() >= self.min_files() && files.iter().all(|file| self.supports(file))
    }

    fn supports(self, file: &File) -> bool {
        match self {
            Self::Compress | Self::CompressToSize => {
                // Creating a job does not read the file.
                let destination = Destination::BesideInput;
                compress(file.path.clone(), Preset::default(), destination).is_ok()
            }
            Self::CompressLossless => {
                let extension = file.path.extension().unwrap_or_default();
                let lossless = ["pdf", "png", "webp", "wav", "flac"];
                lossless
                    .iter()
                    .any(|other| extension.eq_ignore_ascii_case(other))
            }
            Self::SaveAudio | Self::Trim => {
                matches!(file.kind, FileKind::Video | FileKind::Audio)
            }
            Self::MergePdf
            | Self::SplitPdf
            | Self::KeepPages
            | Self::DeletePages
            | Self::RotatePages
            | Self::Protect
            | Self::Unlock
            | Self::EditMetadata
            | Self::ToImages => file.kind == FileKind::Pdf,
            Self::ToPdf => file.kind == FileKind::Image,
            Self::RemoveMetadata if file.kind == FileKind::Pdf => true,
            Self::ConvertVideo | Self::ToGif => file.kind == FileKind::Video,
            Self::Resize
            | Self::ConvertImage
            | Self::Rotate
            | Self::Crop
            | Self::RemoveMetadata => {
                let destination = Destination::BesideInput;
                Edit::default().job(file.path.clone(), destination).is_ok()
            }
        }
    }

    /// The values to ask for, in the order that [`Action::run`] reads them.
    pub fn params(self, text: &Text) -> Vec<Param> {
        let start = || Param::text(text.start, text.start_example);
        let end = || Param::text(text.end, text.end_example);
        match self {
            Self::Compress | Self::CompressLossless | Self::RemoveMetadata | Self::MergePdf => {
                Vec::new()
            }
            Self::SplitPdf => vec![
                Param::choice(text.split_by, text.split_by_choices),
                Param::text(text.pages, text.split_example),
            ],
            Self::KeepPages | Self::DeletePages => {
                vec![Param::text(text.pages, text.pages_example)]
            }
            Self::RotatePages => vec![
                Param::text(text.pages, text.all_pages_example),
                Param::choice(text.direction, text.directions),
            ],
            Self::Protect => vec![
                Param::password(text.new_password, ""),
                Param::password(text.repeat_password, ""),
                Param::choice(text.allow, text.allow_choices),
                Param::password(text.owner_password, text.owner_password_example),
            ],
            Self::ToImages => vec![
                Param::text(text.pages, text.all_pages_example),
                Param::choice(text.format, &["JPG", "PNG"]),
                Param::choice(text.resolution, DPI_NAMES),
            ],
            Self::ToPdf => vec![
                Param::choice(text.paper, text.papers),
                Param::choice(text.orientation, text.orientations),
                Param::choice(text.margin, MARGIN_NAMES),
            ],
            Self::Unlock => vec![Param::password(text.password, "")],
            Self::EditMetadata => [text.title, text.author, text.subject, text.keywords]
                .map(|label| Param::text(label, text.metadata_example))
                .into(),
            Self::CompressToSize => vec![
                Param::text(text.largest_size, "10 MB"),
                Param::choice(text.if_too_large, text.if_too_large_choices),
            ],
            Self::ConvertVideo => {
                vec![Param::choice(text.format, &["MP4", "MKV", "WebM", "MOV"])]
            }
            Self::SaveAudio => {
                vec![Param::choice(text.format, &["MP3", "AAC (M4A)", "Opus"])]
            }
            Self::Trim => vec![start(), end(), Param::choice(text.cut, text.cut_choices)],
            Self::ToGif => vec![
                start(),
                end(),
                Param::choice(text.width, GIF_WIDTH_NAMES),
                Param::choice(text.frames, GIF_RATE_NAMES),
            ],
            Self::Resize => vec![Param::text(text.new_size, text.new_size_example)],
            Self::ConvertImage => {
                vec![Param::choice(text.format, &["JPG", "PNG", "WebP", "AVIF"])]
            }
            Self::Rotate => vec![Param::choice(text.direction, text.directions)],
            Self::Crop => vec![Param::text(text.keep, text.keep_example)],
        }
    }

    /// Reads the values from [`Action::params`], or tells the user what is wrong.
    pub fn run(self, params: &[Param], text: &Text) -> std::result::Result<Run, &'static str> {
        Ok(match (self, params) {
            (Self::CompressToSize, [size, too_large]) => Run::CompressWith(Mode::Target {
                bytes: parse_size(size.typed()).map_err(|_| text.invalid_size)?,
                keep_smallest: too_large.index() == 1,
            }),
            (Self::CompressLossless, _) => Run::CompressWith(Mode::Lossless),
            (Self::ConvertVideo, [format]) => Run::ConvertVideo(ConvertVideo {
                format: VideoFormat::ALL[format.index()],
                codec: None,
            }),
            (Self::SaveAudio, [format]) => Run::SaveAudio(ConvertAudio {
                format: AudioFormat::ALL[format.index()],
                bitrate: None,
            }),
            (Self::Trim, [start, end, cut]) => {
                let range = range(start, end, text)?;
                if range == TimeRange::default() {
                    return Err(text.no_range);
                }
                Run::Trim(Trim {
                    range,
                    fast: cut.index() == 1,
                })
            }
            (Self::ToGif, [start, end, width, fps]) => Run::ToGif(ToGif {
                range: range(start, end, text)?,
                width: GIF_WIDTHS[width.index()],
                fps: GIF_RATES[fps.index()],
            }),
            (Self::Resize, [size]) => Run::EditImage(Edit {
                resize: Some(compact(size).parse().map_err(|_| text.invalid_new_size)?),
                ..Edit::default()
            }),
            (Self::ConvertImage, [format]) => Run::EditImage(Edit {
                format: Some(Format::ALL[format.index()]),
                ..Edit::default()
            }),
            (Self::Rotate, [direction]) => Run::EditImage(Edit {
                rotate: Some([Rotate::Right, Rotate::Left, Rotate::Half][direction.index()]),
                ..Edit::default()
            }),
            (Self::Crop, [part]) => Run::EditImage(Edit {
                crop: Some(compact(part).parse().map_err(|_| text.invalid_crop)?),
                ..Edit::default()
            }),
            (Self::RemoveMetadata, _) => Run::StripMetadata,
            (Self::MergePdf, _) => Run::MergePdf,
            (Self::SplitPdf, [by, value]) => Run::SplitPdf(if by.index() == 0 {
                let count = value.typed().parse().ok().filter(|count| *count > 0);
                SplitBy::Every(count.ok_or(text.invalid_page_count)?)
            } else {
                SplitBy::Ranges(pages(value, text)?)
            }),
            (Self::KeepPages, [value]) => Run::EditPages(pdf::Edit::Keep(pages(value, text)?)),
            (Self::DeletePages, [value]) => Run::EditPages(pdf::Edit::Delete(pages(value, text)?)),
            (Self::RotatePages, [value, direction]) => {
                let pages = match value.typed() {
                    "" => Pages(vec![PageRange { from: 1, to: None }]),
                    _ => pages(value, text)?,
                };
                Run::EditPages(pdf::Edit::Rotate(pages, [90, 270, 180][direction.index()]))
            }
            (Self::Protect, [password, repeated, allow, owner]) => {
                if password.secret().is_empty() {
                    return Err(text.no_password);
                }
                if password.secret() != repeated.secret() {
                    return Err(text.different_passwords);
                }
                if password.secret() == owner.secret() {
                    return Err(text.same_owner_password);
                }
                let owner = Some(owner.secret()).filter(|owner| !owner.is_empty());
                Run::Protect(Protect {
                    owner_password: owner.map(Password::new),
                    allow_print: matches!(allow.index(), 0 | 1),
                    allow_copy: matches!(allow.index(), 0 | 2),
                    ..Protect::new(Password::new(password.secret()))
                })
            }
            (Self::Unlock, [password]) => {
                if password.secret().is_empty() {
                    return Err(text.no_password);
                }
                Run::Unlock(Unlock {
                    password: Password::new(password.secret()),
                })
            }
            (Self::EditMetadata, [title, author, subject, keywords]) => {
                let task = EditMetadata {
                    title: title.changed(),
                    author: author.changed(),
                    subject: subject.changed(),
                    keywords: keywords.changed(),
                    password: None,
                };
                let values = [&task.title, &task.author, &task.subject, &task.keywords];
                if values.iter().all(|value| value.is_none()) {
                    return Err(text.nothing_changed);
                }
                Run::EditMetadata(task)
            }
            (Self::ToImages, [value, format, dpi]) => Run::ToImages(ToImages {
                pages: match value.typed() {
                    "" => None,
                    _ => Some(pages(value, text)?),
                },
                format: [Format::Jpeg, Format::Png][format.index()],
                dpi: DPI[dpi.index()],
                ..ToImages::default()
            }),
            (Self::ToPdf, [paper, orientation, margin]) => Run::ToPdf(FromImages {
                paper: PAPERS[paper.index()],
                orientation: [
                    Orientation::Auto,
                    Orientation::Portrait,
                    Orientation::Landscape,
                ][orientation.index()],
                margin: MARGINS[margin.index()],
            }),
            _ => Run::Compress,
        })
    }
}

/// Accepts `800 x 600` too.
fn compact(param: &Param) -> String {
    param.typed().replace(' ', "").to_lowercase()
}

fn pages(param: &Param, text: &Text) -> std::result::Result<Pages, &'static str> {
    param.typed().parse().map_err(|_| text.invalid_pages)
}

/// An empty start or end means that of the file.
fn range(start: &Param, end: &Param, text: &Text) -> std::result::Result<TimeRange, &'static str> {
    let time = |param: &Param| match param.typed() {
        "" => Ok(None),
        typed => parse_time(typed).map(Some).map_err(|_| text.invalid_time),
    };
    let (start, end) = (time(start)?.unwrap_or_default(), time(end)?);
    if end.is_some_and(|end| end <= start) {
        return Err(text.end_before_start);
    }
    Ok(TimeRange { start, end })
}

#[cfg(test)]
mod tests {
    use ciut_core::image::{Crop, Resize};

    use super::*;
    use crate::{
        line_edit::LineEdit,
        params::Value,
        text::{ENGLISH, INDONESIAN},
    };

    #[test]
    fn every_action_creates_jobs_for_the_files_it_supports() {
        let options = Options {
            preset: Preset::default(),
            in_place: true,
            output_dir: None,
        };
        for text in [&ENGLISH, &INDONESIAN] {
            for action in Action::ALL {
                let mut params = action.params(text);
                for param in &mut params {
                    if let Value::Text { line, .. } = &mut param.value {
                        line.insert(match param.label {
                            label if label == text.end || label == text.owner_password => "2",
                            label if label == text.keep => "16:9",
                            _ => "1",
                        });
                    }
                }
                let run = action.run(&params, text).unwrap();
                for name in ["a.mp4", "a.mp3", "a.jpg", "a.png", "a.flac", "a.pdf"] {
                    let file = File {
                        path: name.into(),
                        kind: FileKind::from_path(name.as_ref()).unwrap(),
                        bytes: 1,
                    };
                    if action.supports(&file) {
                        assert!(
                            run.job(&[file], &options, None).is_ok(),
                            "{action:?} {name}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn reads_the_new_size_of_an_image() {
        let run = |action: Action, typed| {
            let mut params = action.params(&ENGLISH);
            let mut key = LineEdit::default();
            key.insert(typed);
            if let Value::Text { line, .. } = &mut params[0].value {
                *line = key;
            }
            match action.run(&params, &ENGLISH) {
                Ok(Run::EditImage(edit)) => Ok(edit),
                Ok(_) => panic!("not an edit"),
                Err(problem) => Err(problem),
            }
        };
        let edit = run(Action::Resize, "800 X 600").unwrap();
        assert_eq!(edit.resize, Some(Resize::Exact(800, 600)));
        assert!(run(Action::Resize, "big").is_err());
        let edit = run(Action::Crop, " 16:9 ").unwrap();
        assert_eq!(edit.crop, Some(Crop::Ratio(16, 9)));
        assert!(run(Action::Crop, "").is_err());
    }

    #[test]
    fn choices_match_their_values() {
        let formats = [Format::Jpeg, Format::Png, Format::WebP, Format::Avif];
        assert_eq!(Format::ALL, formats);
        let names = VideoFormat::ALL.map(VideoFormat::name);
        assert_eq!(names, ["mp4", "mkv", "webm", "mov"]);
        let names = AudioFormat::ALL.map(AudioFormat::name);
        assert_eq!(names, ["mp3", "aac", "opus"]);
        for (width, name) in GIF_WIDTHS.iter().zip(GIF_WIDTH_NAMES) {
            assert_eq!(format!("{width} px"), *name);
        }
        for (dpi, name) in DPI.iter().zip(DPI_NAMES) {
            assert_eq!(format!("{dpi} DPI"), *name);
        }
        for (margin, name) in MARGINS.iter().zip(MARGIN_NAMES) {
            assert_eq!(format!("{margin} mm"), *name);
        }
        for text in [&ENGLISH, &INDONESIAN] {
            assert_eq!(text.papers.len(), PAPERS.len());
            assert_eq!(text.papers[3], format!("{:?}", PAPERS[3]));
        }
        for (rate, name) in GIF_RATES.iter().zip(GIF_RATE_NAMES) {
            assert_eq!(rate.to_string(), *name);
        }
        assert_eq!(
            (GIF_WIDTHS[0], GIF_RATES[0]),
            (ToGif::default().width, ToGif::default().fps)
        );
    }
}

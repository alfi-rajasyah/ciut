//! The dialog that turns an address into download jobs. It draws nothing.

use std::{path::PathBuf, thread::JoinHandle, time::Duration};

use ciut_core::{
    CancelToken, Destination, Error, Job, Preset, Result, compress,
    download::{
        AudioFormat, Container, Download, DownloadUrl, Entry, Format, Found, Placement, Playlist,
        Quality, Source, Subtitle, Subtitles, Video,
    },
};
use opentui::input::{KeyCode, KeyEvent};

use crate::line_edit::{LineEdit, command_key};

const PAGE: usize = 10;
/// For playlists. The site tells the real ones only for a single video.
const COMMON_RESOLUTIONS: [u32; 6] = [2160, 1440, 1080, 720, 480, 360];
const COMMON_LANGUAGES: [&str; 2] = ["en", "id"];

/// Starts to ask the site. The answer arrives at [`Dialog::found`] with the same number.
pub type LookUp = Box<dyn Fn(DownloadUrl, u64) -> Lookup>;

/// A running question to the site. Dropping it stops yt-dlp, also when Ciut quits.
pub struct Lookup {
    pub number: u64,
    pub cancel: CancelToken,
    pub thread: Option<JoinHandle<()>>,
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub enum Dialog {
    Address {
        line: LineEdit,
        problem: Option<Error>,
    },
    LookingUp {
        line: LineEdit,
        lookup: Lookup,
    },
    Pick(Picker),
    Choose(Box<Form>),
}

/// What the model must do after a key.
pub enum Step {
    Stay,
    Close,
    LookUp(DownloadUrl),
    Submit(Vec<Request>),
}

/// One video to save, with all choices of the user.
#[derive(Clone)]
pub struct Request {
    pub title: String,
    download: Download,
    compress: Option<Preset>,
}

impl Request {
    pub fn job(&self, folder: PathBuf) -> Result<Job> {
        let (download, folder) = (self.download.clone(), Destination::Folder(folder));
        match self.compress {
            None => download.job(folder),
            Some(preset) => download.job_then(folder, move |file| {
                compress(file, preset, Destination::BesideInput)
            }),
        }
    }
}

impl Dialog {
    pub fn new(address: &str) -> Self {
        let mut line = LineEdit::default();
        line.insert(address);
        Self::Address {
            line,
            problem: None,
        }
    }

    pub fn key(&mut self, key: &KeyEvent) -> Step {
        match self {
            Self::Address { line, problem } => match key.code {
                KeyCode::Escape => Step::Close,
                KeyCode::Enter => match DownloadUrl::parse(line.text()) {
                    Ok(url) => Step::LookUp(url),
                    Err(error) => {
                        *problem = Some(error.into());
                        Step::Stay
                    }
                },
                _ => {
                    line.key(key);
                    *problem = None;
                    Step::Stay
                }
            },
            Self::LookingUp { line, .. } => {
                if key.code == KeyCode::Escape {
                    *self = Self::Address {
                        line: std::mem::take(line),
                        problem: None,
                    };
                }
                Step::Stay
            }
            Self::Pick(picker) => match command_key(key) {
                KeyCode::Escape => Step::Close,
                KeyCode::Enter => {
                    let picker = std::mem::take(picker);
                    *self = Self::Choose(Box::new(Form::for_playlist(picker)));
                    Step::Stay
                }
                code => {
                    picker.key(code);
                    Step::Stay
                }
            },
            Self::Choose(form) => match command_key(key) {
                KeyCode::Escape => match form.picker.take() {
                    Some(picker) => {
                        *self = Self::Pick(picker);
                        Step::Stay
                    }
                    None => Step::Close,
                },
                KeyCode::Enter => Step::Submit(form.downloads()),
                code => {
                    form.key(code);
                    Step::Stay
                }
            },
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Self::Address { line, problem } = self {
            line.insert(text.trim());
            *problem = None;
        }
    }

    /// Waits for the answer to the address in the dialog.
    pub fn wait(&mut self, lookup: Lookup) {
        if let Self::Address { line, .. } = self {
            let line = std::mem::take(line);
            *self = Self::LookingUp { line, lookup };
        }
    }

    pub fn found(&mut self, number: u64, result: Result<Found>) {
        let Self::LookingUp { line, lookup } = self else {
            return;
        };
        if lookup.number != number {
            return;
        }
        *self = match result {
            Ok(Found::Video(video)) => Self::Choose(Box::new(Form::for_video(video))),
            Ok(Found::Playlist(playlist)) => Self::Pick(Picker::new(playlist)),
            Err(error) => Self::Address {
                line: std::mem::take(line),
                problem: Some(error),
            },
        };
    }
}

/// Chooses videos of a playlist.
#[derive(Default)]
pub struct Picker {
    pub title: String,
    pub entries: Vec<Entry>,
    /// One for each entry.
    pub chosen: Vec<bool>,
    pub cursor: usize,
}

impl Picker {
    fn new(playlist: Playlist) -> Self {
        Self {
            title: playlist.title,
            chosen: vec![true; playlist.entries.len()],
            entries: playlist.entries,
            cursor: 0,
        }
    }

    pub fn count(&self) -> usize {
        self.chosen.iter().filter(|chosen| **chosen).count()
    }

    fn key(&mut self, code: KeyCode) {
        let last = self.entries.len().saturating_sub(1);
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(PAGE),
            KeyCode::PageDown => self.cursor = (self.cursor + PAGE).min(last),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = last,
            KeyCode::Char(' ') => {
                if let Some(chosen) = self.chosen.get_mut(self.cursor) {
                    *chosen = !*chosen;
                }
            }
            KeyCode::Char('a') => {
                let choose = self.count() < self.chosen.len();
                self.chosen.fill(choose);
            }
            _ => {}
        }
    }

    /// The chosen entries, or else the one under the cursor.
    fn targets(&self) -> Vec<&Entry> {
        let none = self.count() == 0;
        let entries = self.entries.iter().zip(&self.chosen).enumerate();
        entries
            .filter(|(index, (_, chosen))| **chosen || (none && *index == self.cursor))
            .map(|(_, (entry, _))| entry)
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Kind,
    Format,
    Quality,
    Subtitles,
    SubtitlePlacement,
    Thumbnail,
    Compress,
}

/// Chooses how to save one video, or all chosen videos of a playlist.
pub struct Form {
    /// To go back to.
    picker: Option<Picker>,
    videos: Vec<(String, Source)>,
    /// Of a single video.
    pub duration: Option<Duration>,
    qualities: Vec<Quality>,
    audio_bytes: Option<u64>,
    languages: Vec<Subtitle>,
    has_thumbnail: bool,

    pub cursor: usize,
    pub is_audio: bool,
    container: Container,
    audio: AudioFormat,
    /// `None` for the best one.
    pub resolution: Option<u32>,
    pub language: Option<Subtitle>,
    pub subtitle_placement: Placement,
    pub thumbnail: Option<Placement>,
    /// What to do with the downloaded file.
    pub compress: Option<Preset>,
}

impl Form {
    fn for_video(video: Video) -> Self {
        let mut form = Self {
            picker: None,
            videos: vec![(video.title, video.source)],
            duration: video.duration,
            qualities: video.qualities,
            audio_bytes: video.audio_bytes,
            languages: video.subtitles,
            has_thumbnail: video.has_thumbnail,
            cursor: 0,
            is_audio: false,
            container: Container::default(),
            audio: AudioFormat::default(),
            resolution: None,
            language: None,
            subtitle_placement: Placement::default(),
            thumbnail: None,
            compress: None,
        };
        form.resolution = form.resolutions()[0];
        form
    }

    fn for_playlist(picker: Picker) -> Self {
        let targets = picker.targets().into_iter();
        let videos = targets
            .map(|entry| (entry.title.clone(), entry.source.clone()))
            .collect();
        let languages = COMMON_LANGUAGES.map(|language| Subtitle {
            language: language.into(),
            automatic: false,
        });
        Self {
            picker: Some(picker),
            videos,
            duration: None,
            qualities: Vec::new(),
            audio_bytes: None,
            languages: languages.into(),
            has_thumbnail: true,
            cursor: 0,
            is_audio: false,
            container: Container::default(),
            audio: AudioFormat::default(),
            resolution: None,
            language: None,
            subtitle_placement: Placement::default(),
            thumbnail: None,
            compress: None,
        }
    }

    /// The title of the only video, or else the number of videos.
    pub fn title(&self) -> std::result::Result<&str, usize> {
        match self.videos.as_slice() {
            [(title, _)] => Ok(title),
            videos => Err(videos.len()),
        }
    }

    /// Whether the videos can have less than the chosen resolution.
    pub fn is_limit(&self) -> bool {
        self.picker.is_some()
    }

    pub fn format(&self) -> Format {
        if self.is_audio {
            Format::Audio(self.audio)
        } else {
            Format::Video {
                container: self.container,
                max_resolution: self.resolution,
            }
        }
    }

    /// Estimated size, if the site tells enough. Ciut encodes MP3 again, so that size differs.
    pub fn bytes(&self) -> Option<u64> {
        if self.is_audio {
            return self.audio_bytes.filter(|_| self.audio != AudioFormat::Mp3);
        }
        let mut qualities = self.qualities.iter();
        qualities
            .find(|quality| {
                quality.container == self.container && Some(quality.resolution) == self.resolution
            })?
            .bytes
    }

    /// The fields that apply to the current choices.
    pub fn fields(&self) -> Vec<Field> {
        let mut fields = vec![Field::Kind, Field::Format];
        if !self.is_audio {
            fields.push(Field::Quality);
            if !self.languages.is_empty() {
                fields.push(Field::Subtitles);
            }
            if self.language.is_some() {
                fields.push(Field::SubtitlePlacement);
            }
        }
        if self.has_thumbnail {
            fields.push(Field::Thumbnail);
        }
        fields.push(Field::Compress);
        fields
    }

    fn containers(&self) -> Vec<Container> {
        let has = |container: &Container| {
            // Without information, WebM is the only one that a site may not have.
            let unknown = self.qualities.is_empty() && *container != Container::Webm;
            unknown
                || self
                    .qualities
                    .iter()
                    .any(|quality| quality.container == *container)
        };
        Container::ALL.into_iter().filter(has).collect()
    }

    /// Best first, and never empty.
    fn resolutions(&self) -> Vec<Option<u32>> {
        if self.is_limit() {
            let common = COMMON_RESOLUTIONS.map(Some);
            return [None].into_iter().chain(common).collect();
        }
        let resolutions: Vec<_> = self
            .qualities
            .iter()
            .filter(|quality| quality.container == self.container)
            .map(|quality| Some(quality.resolution))
            .collect();
        if resolutions.is_empty() {
            vec![None]
        } else {
            resolutions
        }
    }

    fn key(&mut self, code: KeyCode) {
        let fields = self.fields();
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.cursor = (self.cursor + 1).min(fields.len() - 1);
            }
            KeyCode::Left | KeyCode::Char('h') => self.change(fields[self.cursor], -1),
            KeyCode::Right | KeyCode::Char('l' | ' ') => self.change(fields[self.cursor], 1),
            _ => {}
        }
    }

    /// Goes to the next or previous choice of a field.
    fn change(&mut self, field: Field, by: isize) {
        match field {
            Field::Kind => self.is_audio = !self.is_audio,
            Field::Format if self.is_audio => self.audio = step(&AudioFormat::ALL, &self.audio, by),
            Field::Format => {
                self.container = step(&self.containers(), &self.container, by);
                let resolutions = self.resolutions();
                // The containers do not always have the same resolutions.
                if !resolutions.contains(&self.resolution) {
                    let lower = resolutions.iter().find(|other| **other <= self.resolution);
                    self.resolution = *lower.unwrap_or(&resolutions[0]);
                }
            }
            Field::Quality => self.resolution = step(&self.resolutions(), &self.resolution, by),
            Field::Subtitles => {
                let languages = self.languages.iter().cloned().map(Some);
                let choices: Vec<_> = [None].into_iter().chain(languages).collect();
                self.language = step(&choices, &self.language, by);
            }
            Field::SubtitlePlacement => {
                let choices = [Placement::Separate, Placement::Embedded];
                self.subtitle_placement = step(&choices, &self.subtitle_placement, by);
            }
            Field::Thumbnail => {
                let choices = [None, Some(Placement::Separate), Some(Placement::Embedded)];
                let count = if self.holds_thumbnail() { 3 } else { 2 };
                self.thumbnail = step(&choices[..count], &self.thumbnail, by);
            }
            Field::Compress => {
                let presets = Preset::ALL.into_iter().map(Some);
                let choices: Vec<_> = [None].into_iter().chain(presets).collect();
                self.compress = step(&choices, &self.compress, by);
            }
        }
        if self.thumbnail == Some(Placement::Embedded) && !self.holds_thumbnail() {
            self.thumbnail = Some(Placement::Separate);
        }
    }

    fn holds_thumbnail(&self) -> bool {
        self.is_audio || self.container != Container::Webm
    }

    fn downloads(&self) -> Vec<Request> {
        let subtitles = self.language.as_ref().filter(|_| !self.is_audio);
        let subtitles = subtitles.map(|subtitle| Subtitles {
            languages: vec![subtitle.language.clone()],
            placement: self.subtitle_placement,
        });
        let videos = self.videos.iter().cloned();
        videos
            .map(|(title, source)| {
                let mut download = Download::new(source, self.format());
                download.subtitles = subtitles.clone();
                download.thumbnail = self.thumbnail;
                Request {
                    title,
                    download,
                    compress: self.compress,
                }
            })
            .collect()
    }
}

/// The choice after or before the current one, in a circle.
fn step<T: Clone + PartialEq>(choices: &[T], current: &T, by: isize) -> T {
    let index = choices.iter().position(|choice| choice == current);
    let next = index.unwrap_or(0) as isize + by;
    choices[next.rem_euclid(choices.len() as isize) as usize].clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quality(container: Container, resolution: u32) -> Quality {
        Quality {
            container,
            resolution,
            bytes: Some(u64::from(resolution) * 1000),
        }
    }

    fn video() -> Video {
        Video {
            source: DownloadUrl::parse("https://example.com/v").unwrap().into(),
            title: "Clip".into(),
            duration: None,
            qualities: vec![
                quality(Container::Mp4, 1080),
                quality(Container::Mp4, 720),
                quality(Container::Webm, 720),
            ],
            audio_bytes: Some(5),
            subtitles: Vec::new(),
            has_thumbnail: true,
        }
    }

    #[test]
    fn offers_only_choices_that_work_together() {
        let mut form = Form::for_video(video());
        assert_eq!(
            (form.resolution, form.bytes()),
            (Some(1080), Some(1_080_000))
        );
        form.change(Field::Thumbnail, -1);
        assert_eq!(form.thumbnail, Some(Placement::Embedded));
        form.change(Field::Format, 1);
        assert_eq!((form.resolution, form.bytes()), (Some(720), Some(720_000)));
        assert_eq!(form.thumbnail, Some(Placement::Separate));
        form.change(Field::Format, 1);
        assert_eq!(form.container, Container::Mp4, "the site has no MKV");

        form.change(Field::Kind, 1);
        assert_eq!(
            form.fields(),
            [
                Field::Kind,
                Field::Format,
                Field::Thumbnail,
                Field::Compress
            ]
        );
        assert_eq!(form.bytes(), None);
        form.change(Field::Format, 1);
        assert_eq!(form.bytes(), Some(5));
    }

    #[test]
    fn offers_the_best_quality_if_the_site_tells_nothing() {
        let form = Form::for_video(Video {
            qualities: Vec::new(),
            ..video()
        });
        assert_eq!(form.resolutions(), [None]);
        assert_eq!(form.containers(), [Container::Mp4, Container::Mkv]);
    }

    #[test]
    fn creates_a_job_for_every_combination() {
        let mut form = Form::for_video(video());
        for (is_audio, container) in [
            (false, Container::Mp4),
            (false, Container::Webm),
            (false, Container::Mkv),
            (true, Container::Mp4),
        ] {
            (form.is_audio, form.container) = (is_audio, container);
            for audio in AudioFormat::ALL {
                form.audio = audio;
                form.change(Field::Thumbnail, -1);
                form.change(Field::Compress, 1);
                for request in form.downloads() {
                    assert!(request.job("folder".into()).is_ok());
                }
            }
        }
    }
}

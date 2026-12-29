use std::{
    fs,
    io::{self, Write},
    num::{NonZeroU32, NonZeroUsize},
    path::{Path, PathBuf},
    thread,
};

use serde::{Deserialize, Deserializer, de::Error as _};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};

use crate::{Preset, parse_size, paths};

/// The settings in `config.toml`. Every setting is optional.
///
/// Passwords and web tokens must never become settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Preset for compress actions.
    pub preset: Preset,
    /// Folder for results. Without it, a result is saved beside its input.
    #[serde(deserialize_with = "folder")]
    pub output_dir: Option<PathBuf>,
    /// Number of jobs that run at the same time.
    pub jobs: Option<NonZeroUsize>,
    /// Whether the user has seen [`download::REMINDER`](crate::download::REMINDER).
    pub download_reminder_seen: bool,
    /// Colors of the terminal UI.
    pub theme: Theme,
    /// Language of the terminal UI and the web page.
    pub language: Language,
    /// Settings of the web page, in the `[web]` table.
    pub web: WebConfig,
    /// Actions that the user saved with their values.
    pub saved_presets: Vec<SavedPreset>,
}

/// Limits that keep the web page from filling the disk or blocking the computer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    pub port: u16,
    /// Largest file that the page accepts, in bytes. The file has a text such as `500MB`.
    #[serde(deserialize_with = "size")]
    pub max_upload: u64,
    /// Largest total of all sent files and results, in bytes.
    #[serde(deserialize_with = "size")]
    pub max_storage: u64,
    /// Number of jobs that run at the same time.
    pub jobs: NonZeroUsize,
    /// Number of jobs that can wait.
    pub queue: usize,
    /// Longest time for one job.
    pub job_minutes: NonZeroU32,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            port: 8080,
            max_upload: 500_000_000,
            max_storage: 5_000_000_000,
            jobs: NonZeroUsize::new(2).expect("not zero"),
            queue: 20,
            job_minutes: NonZeroU32::new(30).expect("not zero"),
        }
    }
}

/// An action with its values, under a name that the user chose.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedPreset {
    pub name: String,
    /// The terminal UI ignores a preset with an action that it does not know.
    pub action: String,
    /// In the order of the dialog of the action.
    #[serde(default)]
    pub values: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    NoColor,
}

impl Theme {
    /// The name in the configuration file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::NoColor => "no-color",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "id")]
    Indonesian,
}

impl Language {
    /// The name in the configuration file.
    pub fn name(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Indonesian => "id",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read the configuration file {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("cannot save the configuration file {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
    /// The message names the line.
    #[error("the configuration file {} is not valid\n{source}", path.display())]
    Invalid {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
}

impl Config {
    /// Loads the file from its usual place. Without a file, all settings have their defaults.
    pub fn load() -> Result<Self, ConfigError> {
        match paths::config_file() {
            Some(path) => Self::load_from(&path),
            None => Ok(Self::default()),
        }
    }

    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        parse(path, &read(path)?)
    }

    /// Changes settings in the file and returns the new configuration.
    ///
    /// Reads the file again first, and touches only the settings that `change` changes. Comments
    /// and edits that the user made in the meantime stay. A file that is not valid stays as it is.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<Self, ConfigError> {
        let path = paths::config_file().ok_or_else(|| ConfigError::Write {
            path: "config.toml".into(),
            source: io::Error::new(io::ErrorKind::NotFound, "no home folder"),
        })?;
        Self::update_in(&path, change)
    }

    pub fn update_in(path: &Path, change: impl FnOnce(&mut Self)) -> Result<Self, ConfigError> {
        let text = read(path)?;
        let old = parse(path, &text)?;
        let mut new = old.clone();
        change(&mut new);
        if new == old {
            return Ok(new);
        }

        let failed = |source| ConfigError::Write {
            path: path.to_owned(),
            source,
        };
        let mut document: DocumentMut = text
            .parse()
            .map_err(|error| failed(io::Error::new(io::ErrorKind::InvalidData, error)))?;
        if new.preset != old.preset {
            set(&mut document, "preset", Some(new.preset.name().into()));
        }
        if new.output_dir != old.output_dir {
            let folder = match &new.output_dir {
                Some(folder) => Some(folder.to_str().ok_or_else(|| {
                    failed(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "the folder name is not valid Unicode",
                    ))
                })?),
                None => None,
            };
            set(&mut document, "output_dir", folder.map(Value::from));
        }
        if new.jobs != old.jobs {
            let jobs = new.jobs.map(|jobs| Value::from(jobs.get() as i64));
            set(&mut document, "jobs", jobs);
        }
        if new.download_reminder_seen != old.download_reminder_seen {
            let seen = Value::from(new.download_reminder_seen);
            set(&mut document, "download_reminder_seen", Some(seen));
        }
        if new.theme != old.theme {
            set(&mut document, "theme", Some(new.theme.name().into()));
        }
        if new.language != old.language {
            set(&mut document, "language", Some(new.language.name().into()));
        }
        if new.saved_presets != old.saved_presets {
            set_presets(&mut document, &old.saved_presets, &new.saved_presets);
        }

        // Never save something that cannot be loaded, such as a relative folder.
        let text = document.to_string();
        let new = parse(path, &text)?;
        replace(path, &text).map_err(failed)?;
        Ok(new)
    }

    /// The number of jobs to run at the same time. The default stays low, because each job can
    /// need much memory and may use several cores itself.
    pub fn workers(&self) -> NonZeroUsize {
        self.jobs.unwrap_or_else(|| {
            let cores = thread::available_parallelism().map_or(1, NonZeroUsize::get);
            NonZeroUsize::new(cores.min(4)).unwrap_or(NonZeroUsize::MIN)
        })
    }
}

/// Reads the file. A missing file is empty.
fn read(path: &Path) -> Result<String, ConfigError> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result.map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        }),
    }
}

fn parse(path: &Path, text: &str) -> Result<Config, ConfigError> {
    toml::from_str(text).map_err(|source| ConfigError::Invalid {
        path: path.to_owned(),
        source: Box::new(source),
    })
}

/// Sets or removes one setting, and keeps a comment behind it.
fn set(document: &mut DocumentMut, key: &str, value: Option<Value>) {
    let Some(mut value) = value else {
        document.remove(key);
        return;
    };
    if let Some(old) = document.get(key).and_then(|item| item.as_value()) {
        *value.decor_mut() = old.decor().clone();
    }
    document[key] = value.into();
}

/// Writes the presets as `[[saved_presets]]`. Presets that stay keep their comments.
fn set_presets(document: &mut DocumentMut, old: &[SavedPreset], new: &[SavedPreset]) {
    let tables = document.remove("saved_presets");
    let tables = tables.and_then(|item| item.into_array_of_tables().ok());
    let mut result = ArrayOfTables::new();
    for preset in new {
        let kept = old.iter().position(|other| other == preset);
        let kept = kept.and_then(|index| tables.as_ref()?.get(index).cloned());
        result.push(kept.unwrap_or_else(|| {
            let mut table = Table::new();
            table["name"] = Item::Value(preset.name.as_str().into());
            table["action"] = Item::Value(preset.action.as_str().into());
            let values: Array = preset.values.iter().map(String::as_str).collect();
            table["values"] = Item::Value(values.into());
            table
        }));
    }
    if !result.is_empty() {
        document["saved_presets"] = Item::ArrayOfTables(result);
    }
}

/// Replaces the file in one step, so a crash cannot leave half a file.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    // Many people keep their settings elsewhere and link to them. Replace the real file.
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(text.as_bytes())?;
    if let Ok(metadata) = fs::metadata(path) {
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

impl<'de> Deserialize<'de> for Preset {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(D::Error::custom)
    }
}

fn folder<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PathBuf>, D::Error> {
    let path = PathBuf::deserialize(deserializer)?;
    // A relative path would mean another folder each time.
    paths::expand_home(&path)
        .filter(|path| path.is_absolute())
        .map(Some)
        .ok_or_else(|| D::Error::custom("expected an absolute path or a path that starts with ~/"))
}

fn size<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    parse_size(&String::deserialize(deserializer)?).map_err(D::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> Result<Config, ConfigError> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        fs::write(&path, text).unwrap();
        Config::load_from(&path)
    }

    #[test]
    fn works_without_a_file() {
        let config = Config::load_from(Path::new("/does/not/exist.toml")).unwrap();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn reads_settings() {
        let config = load("preset = \"max\"\noutput_dir = \"~/small\"\njobs = 2").unwrap();
        assert_eq!(config.preset, Preset::Max);
        assert!(config.output_dir.unwrap().ends_with("small"));
        assert_eq!(config.jobs, NonZeroUsize::new(2));
    }

    #[test]
    fn reads_the_web_settings() {
        let web = load("[web]\nmax_upload = \"2GB\"\nqueue = 5").unwrap().web;
        assert_eq!((web.max_upload, web.queue), (2_000_000_000, 5));
        assert_eq!(web.port, 8080);
    }

    #[test]
    fn names_the_wrong_line() {
        for wrong in [
            "preset = \"tiny\"",
            "output_dir = \"small\"",
            "jobs = 0",
            "typo = 1",
            "theme = \"pink\"",
            "jobs = ",
            "web = { max_upload = \"big\" }",
        ] {
            let error = load(&format!("# comment\n{wrong}"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("line 2"), "{error}");
        }
    }

    #[test]
    fn update_keeps_comments_and_other_settings() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new/config.toml");
        // The first change creates the file.
        let config = Config::update_in(&path, |config| config.theme = Theme::NoColor).unwrap();
        assert_eq!(config.theme, Theme::NoColor);
        assert_eq!(fs::read_to_string(&path).unwrap(), "theme = \"no-color\"\n");

        let text = "# mine\npreset = \"max\" # small\noutput_dir = \"~/out\"\njobs = 2\n";
        fs::write(&path, text).unwrap();
        let config = Config::update_in(&path, |config| {
            config.preset = Preset::Light;
            config.language = Language::Indonesian;
            config.jobs = None;
            config.download_reminder_seen = true;
        })
        .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# mine\npreset = \"light\" # small\noutput_dir = \"~/out\"\n\
             download_reminder_seen = true\nlanguage = \"id\"\n"
        );
        assert_eq!(Config::load_from(&path).unwrap(), config);
        assert_eq!(fs::read_dir(folder.path().join("new")).unwrap().count(), 1);
    }

    #[test]
    fn update_adds_and_removes_presets() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        let preset = |name: &str| SavedPreset {
            name: name.into(),
            action: "resize".into(),
            values: vec!["50%".into()],
        };
        let one = "[[saved_presets]]\nname = \"one\"\naction = \"resize\"\nvalues = [\"50%\"]\n";
        let mine = "\n# mine\n[[saved_presets]]\nname = 'two' # keep\naction = \"resize\"\n\
                    values = [\"50%\"]\n";
        fs::write(&path, format!("jobs = 2\n\n{one}{mine}")).unwrap();

        let config = Config::update_in(&path, |config| {
            assert_eq!(config.saved_presets, [preset("one"), preset("two")]);
            config.saved_presets.remove(0);
            config.saved_presets.push(preset("a \"b\""));
            config.theme = Theme::Light;
        })
        .unwrap();
        assert_eq!(config.saved_presets, [preset("two"), preset("a \"b\"")]);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("jobs = 2\ntheme = \"light\"\n"), "{text}");
        assert!(text.contains(mine), "{text}");

        Config::update_in(&path, |config| config.saved_presets.clear()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text, "jobs = 2\ntheme = \"light\"\n");
    }

    #[test]
    fn update_never_replaces_or_writes_an_invalid_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        fs::write(&path, "preset = 'tiny'").unwrap();
        assert!(Config::update_in(&path, |config| config.theme = Theme::Light).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "preset = 'tiny'");

        fs::write(&path, "jobs = 2").unwrap();
        let relative = |config: &mut Config| config.output_dir = Some("out".into());
        assert!(Config::update_in(&path, relative).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "jobs = 2");
    }
}

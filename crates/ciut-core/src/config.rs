use std::{
    fs, io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    thread,
};

use serde::{Deserialize, Deserializer, de::Error as _};

use crate::{Preset, paths};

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
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read the configuration file {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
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
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        toml::from_str(&text).map_err(|source| ConfigError::Invalid {
            path: path.to_owned(),
            source: Box::new(source),
        })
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
    fn names_the_wrong_line() {
        for wrong in [
            "preset = \"tiny\"",
            "output_dir = \"small\"",
            "jobs = 0",
            "typo = 1",
            "jobs = ",
        ] {
            let error = load(&format!("# comment\n{wrong}"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("line 2"), "{error}");
        }
    }
}

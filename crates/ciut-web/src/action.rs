use std::path::{Path, PathBuf};

use ciut_core::{Destination, Error, Job, Mode, Preset, Result, compress, parse_size};
use serde::Deserialize;

/// What the browser asks for, with the values of the form.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Action {
    Compress {
        preset: String,
    },
    CompressToSize {
        size: String,
        #[serde(default)]
        keep_smallest: bool,
    },
    CompressLossless,
}

impl Action {
    /// The names of the actions that work on this file. Only looks at its name.
    pub fn names_for(file: &Path) -> Vec<&'static str> {
        let extension = file.extension().unwrap_or_default();
        let has = |list: &[&str]| list.iter().any(|other| extension == *other);
        // Creating a job does not read the file.
        let can_compress =
            compress(file.to_owned(), Preset::default(), Destination::BesideInput).is_ok();
        [
            ("compress", can_compress),
            ("compress-to-size", can_compress),
            (
                "compress-lossless",
                has(&["pdf", "png", "webp", "wav", "flac"]),
            ),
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
        }
    }

    pub fn job(&self, input: PathBuf, destination: Destination) -> Result<Job> {
        let invalid = |message: &str| Error::InvalidOptions(message.to_owned());
        let mode = match self {
            Self::Compress { preset } => Mode::Preset(preset.parse().map_err(invalid)?),
            Self::CompressToSize {
                size,
                keep_smallest,
            } => Mode::Target {
                bytes: parse_size(size).map_err(|error| invalid(&error.to_string()))?,
                keep_smallest: *keep_smallest,
            },
            Self::CompressLossless => Mode::Lossless,
        };
        compress(input, mode, destination)
    }
}

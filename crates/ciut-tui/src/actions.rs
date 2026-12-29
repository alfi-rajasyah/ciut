//! The actions that the user can run on files. An action appears only if an engine supports it.

use std::path::PathBuf;

use ciut_core::{Destination, Job, Preset, Result};

use crate::{browser::File, text::Text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Compress,
}

pub struct Options {
    pub preset: Preset,
    /// Replaces the original files. The user must confirm this each time.
    pub in_place: bool,
    pub output_dir: Option<PathBuf>,
}

impl Options {
    fn destination(&self) -> Destination {
        if self.in_place {
            Destination::InPlace
        } else if let Some(folder) = &self.output_dir {
            Destination::Folder(folder.clone())
        } else {
            Destination::BesideInput
        }
    }
}

impl Action {
    pub const ALL: [Self; 1] = [Self::Compress];

    /// The actions that work on every one of these files.
    pub fn for_files(files: &[File]) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|action| !files.is_empty() && files.iter().all(|file| action.supports(file)))
            .collect()
    }

    pub fn name(self, text: &Text) -> &'static str {
        match self {
            Self::Compress => text.compress,
        }
    }

    /// The name in the CLI and the log.
    pub fn id(self) -> &'static str {
        match self {
            Self::Compress => "compress",
        }
    }

    fn supports(self, file: &File) -> bool {
        match self {
            // Creating a job does not read the file.
            Self::Compress => {
                let preset = Preset::default();
                ciut_core::compress(file.path.clone(), preset, Destination::BesideInput).is_ok()
            }
        }
    }

    /// One job for each file.
    pub fn job(self, file: &File, options: &Options) -> Result<Job> {
        match self {
            Self::Compress => {
                ciut_core::compress(file.path.clone(), options.preset, options.destination())
            }
        }
    }
}

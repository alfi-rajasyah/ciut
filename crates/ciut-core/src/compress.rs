use std::path::PathBuf;

use crate::{Destination, Error, FileKind, Job, Mode, Result, image};

/// Creates the compress job that fits the type of `input`.
pub fn compress(input: PathBuf, mode: impl Into<Mode>, destination: Destination) -> Result<Job> {
    let mode = mode.into();
    let task = match FileKind::from_path(&input) {
        Some(FileKind::Image) => image::Compress { mode },
        Some(FileKind::Pdf | FileKind::Video | FileKind::Audio) | None => {
            return Err(Error::Unsupported);
        }
    };
    Ok(Job::new(task, vec![input], destination).only_if_smaller())
}

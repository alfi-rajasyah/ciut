use std::path::PathBuf;

use crate::{Destination, Error, FileKind, Job, Mode, Result, image};

/// Creates the compress job that fits the type of `input`.
///
/// Fails at once with [`Error::Unsupported`] if Ciut cannot compress files with this extension.
pub fn compress(input: PathBuf, mode: impl Into<Mode>, destination: Destination) -> Result<Job> {
    let mode = mode.into();
    let task = match FileKind::from_path(&input) {
        Some(FileKind::Image) if image::Format::from_path(&input).is_some() => {
            image::Compress { mode }
        }
        _ => return Err(Error::Unsupported),
    };
    Ok(Job::new(task, vec![input], destination).only_if_smaller())
}

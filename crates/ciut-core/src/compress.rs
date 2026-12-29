use std::path::PathBuf;

use crate::{Destination, Error, FileKind, Job, Mode, Result, av, image, pdf};

/// Creates the compress job that fits the type of `input`.
///
/// Fails at once with [`Error::Unsupported`] if Ciut cannot compress files with this extension.
pub fn compress(input: PathBuf, mode: impl Into<Mode>, destination: Destination) -> Result<Job> {
    let mode = mode.into();
    let task = match FileKind::from_path(&input) {
        Some(FileKind::Image) if image::Format::from_path(&input).is_some() => {
            image::Compress { mode }
        }
        Some(FileKind::Pdf) => {
            let task = pdf::Compress {
                mode,
                ..Default::default()
            };
            return Ok(task.job(input, destination));
        }
        Some(FileKind::Video) => {
            return av::CompressVideo { mode, codec: None }.job(input, destination);
        }
        Some(FileKind::Audio) => {
            let bitrate = None;
            return av::CompressAudio { mode, bitrate }.job(input, destination);
        }
        _ => return Err(Error::Unsupported),
    };
    Ok(Job::new(task, vec![input], destination).only_if_smaller())
}

//! Video and audio engine. It runs the FFmpeg that the user installed.
//!
//! Every action is a struct with its options. `job` creates the job from the file extension only,
//! so it is cheap and does not need FFmpeg. The task reads the file when it runs.

mod audio;
mod ffmpeg;
mod fit;
mod gif;
mod probe;
mod time;
mod trim;
mod video;

use std::path::{Path, PathBuf};

pub use audio::{AudioFormat, CompressAudio, ConvertAudio};
pub use gif::ToGif;
pub use time::{ParseTimeError, TimeRange, parse_time};
pub use trim::Trim;
pub use video::{CompressVideo, ConvertVideo, VideoCodec, VideoFormat};

use crate::{Destination, Error, FileKind, Job, Result, Task};

fn job(
    task: impl Task,
    input: PathBuf,
    destination: Destination,
    kinds: &[FileKind],
) -> Result<Job> {
    match FileKind::from_path(&input) {
        Some(kind) if kinds.contains(&kind) => Ok(Job::new(task, vec![input], destination)),
        _ => Err(Error::Unsupported),
    }
}

/// The extension of the input if it is one of `fitting`, in its original case, or else the first.
fn keep_extension<'a>(input: &'a Path, fitting: &[&'a str]) -> &'a str {
    input
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|current| fitting.iter().any(|fit| fit.eq_ignore_ascii_case(current)))
        .unwrap_or(fitting[0])
}

//! Ciut's core: everything that does not depend on a user interface.
//!
//! An engine implements [`Task`]. A user interface wraps the task in a [`Job`], submits it to a
//! [`Queue`], and reacts to the [`Event`]s. The queue, not the engine, decides whether and where a
//! result is saved, so the rules that protect the original file live in one place.

pub mod av;
mod compress;
mod config;
mod doctor;
mod error;
mod file_kind;
pub mod image;
mod job;
mod log;
mod mode;
mod output;
mod paths;
mod preset;
// The FFmpeg and yt-dlp engines will use this.
#[allow(dead_code)]
mod process;
mod queue;
mod size;

pub use compress::compress;
pub use config::{Config, ConfigError, Language, Theme};
pub use doctor::{Tool, ToolCheck, ToolState, check_tools};
pub use error::{Error, Result};
pub use file_kind::FileKind;
pub use job::{CancelToken, Context, Job, Outcome, Report, Task};
pub use log::{Log, LogValue};
pub use mode::Mode;
pub use output::{Destination, Output, OutputFile};
pub use paths::config_file;
pub use preset::Preset;
pub use queue::{Event, EventKind, JobId, Queue};
pub use size::{ParseSizeError, format_size, parse_size};

//! Ciut's core: everything that does not depend on a user interface.
//!
//! An engine implements [`Task`]. A user interface wraps the task in a [`Job`], submits it to a
//! [`Queue`], and reacts to the [`Event`]s. The queue, not the engine, decides whether and where a
//! result is saved, so the rules that protect the original file live in one place.

pub mod av;
mod compress;
mod config;
mod doctor;
pub mod download;
mod error;
mod file_kind;
pub mod image;
mod job;
mod log;
mod mode;
mod output;
mod paths;
pub mod pdf;
mod preset;
mod process;
mod queue;
mod size;
mod text_file;

pub use compress::compress;
pub use config::{Config, ConfigError, Language, SavedPreset, Theme, WebConfig};
pub use doctor::{Tool, ToolCheck, ToolState, check_tools};
pub use error::{Error, Result};
pub use file_kind::FileKind;
pub use job::{CancelToken, Context, Job, Outcome, Report, Task};
pub use log::{Log, LogValue};
pub use mode::Mode;
pub use output::{Destination, Output, OutputFile, safe_stem};
pub use paths::config_file;
pub use preset::Preset;
pub use queue::{Event, EventKind, JobId, Queue};
pub use size::{ParseSizeError, format_size, parse_size};
pub use text_file::TextFile;

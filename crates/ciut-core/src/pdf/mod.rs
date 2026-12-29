//! The PDF engine, built on qpdf.
//!
//! Every task here checks its result with qpdf before it returns, so a file that qpdf cannot
//! process never reaches the user.

mod assemble;
mod compress;
mod content;
mod document;
mod merge;
mod object;
mod organize;
mod pages;
mod split;

pub use compress::{Compress, ImageSettings};
pub use document::{Password, needs_password};
pub use merge::Merge;
pub use organize::{Edit, Organize};
pub use pages::{PageRange, Pages};
pub use split::{Split, SplitBy};

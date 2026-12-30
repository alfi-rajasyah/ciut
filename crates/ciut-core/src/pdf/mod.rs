//! The PDF engine, built on qpdf.
//!
//! Every task here checks its result with qpdf before it returns, so a file that qpdf cannot
//! process never reaches the user.

mod assemble;
mod compress;
mod content;
mod document;
mod from_images;
mod merge;
mod metadata;
mod object;
mod organize;
mod pages;
mod parallel;
mod protect;
mod split;
mod to_images;

pub use compress::{Compress, ImageSettings};
pub use document::{Password, has_password, needs_password};
pub use from_images::{FromImages, Orientation, Paper};
pub use merge::Merge;
pub use metadata::{EditMetadata, Metadata, StripMetadata};
pub use organize::{Edit, Organize};
pub use pages::{PageRange, Pages};
pub use protect::{Protect, Unlock};
pub use split::{Split, SplitBy};
pub use to_images::ToImages;

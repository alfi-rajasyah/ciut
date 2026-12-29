//! The PDF engine, built on qpdf.
//!
//! Every task here checks its result with qpdf before it returns, so a file that qpdf cannot
//! process never reaches the user.

mod compress;
mod content;
mod document;
mod object;

pub use compress::{Compress, ImageSettings};
pub use document::Password;

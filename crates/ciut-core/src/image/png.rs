use oxipng::{Options, PngError, StripChunks};

use super::picture::{MAX_DECODED_BYTES, too_large};
use crate::{Error, Mode, Preset, Result};

pub(super) const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Lossless with every preset. A stronger preset only takes longer.
pub(super) fn compress(data: &[u8], mode: Mode) -> Result<Vec<u8>> {
    let options = Options {
        strip: StripChunks::None,
        max_decompressed_size: Some(MAX_DECODED_BYTES),
        ..Options::from_preset(match mode {
            Mode::Preset(Preset::Light) => 1,
            Mode::Preset(Preset::Balanced) | Mode::Lossless => 3,
            Mode::Preset(Preset::Max) => 5,
            Mode::Target { .. } => return Err(super::no_target()),
        })
    };
    oxipng::optimize_from_memory(data, &options).map_err(|error| match error {
        PngError::InflatedDataTooLong(_) => too_large(),
        error => Error::InvalidInput(error.to_string()),
    })
}

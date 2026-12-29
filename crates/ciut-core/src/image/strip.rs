//! Removes metadata from a file without a change to its pixels. The color profile and the
//! orientation stay, because the picture would look different without them.

use image::metadata::Orientation;

use super::{Format, avif, exif, jpeg, png, webp};
use crate::Result;

pub(super) fn strip(data: &[u8], format: Format) -> Result<Vec<u8>> {
    match format {
        Format::Jpeg => jpeg::strip(data),
        Format::Png => Ok(png::strip(data)),
        Format::WebP => Ok(webp::strip(data)),
        Format::Avif => avif::strip(data),
    }
}

/// The part of `exif` that must stay.
pub(super) fn needed_exif(exif: &[u8]) -> Option<Vec<u8>> {
    Orientation::from_exif_chunk(exif)
        .filter(|orientation| *orientation != Orientation::NoTransforms)
        .map(exif::only_orientation)
}

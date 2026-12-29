use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageError, Limits, metadata::Orientation};

use super::{exif, png};
use crate::{Error, Result};

/// Protects against a small file that expands to fill the memory.
pub(super) const MAX_DECODED_BYTES: usize = 1 << 30;

/// A decoded image.
pub(super) struct Picture {
    pub pixels: Pixels,
    pub icc: Option<Vec<u8>>,
    /// Without the `Exif\0\0` that some formats put in front.
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    /// Color primaries and transfer function (ITU-T H.273) of an AVIF file.
    pub cicp: Option<(u16, u16)>,
    /// Metadata segments of a JPG file, which also include `icc`, `exif`, and `xmp`.
    pub jpeg: Option<super::jpeg::Extras>,
    /// Chunks of a PNG file, which also include `icc`, `exif`, and `xmp`.
    pub png: Option<Vec<([u8; 4], Vec<u8>)>>,
    /// How a viewer must turn the pixels.
    pub orientation: Orientation,
    /// The file has more images, which are not part of this picture.
    pub more_pages: bool,
    /// The pixels are exactly the ones that the author saved.
    pub from_lossless: bool,
}

pub(super) enum Pixels {
    Plain(DynamicImage),
    /// Four bytes for each pixel. 0 is no ink.
    Cmyk {
        width: u32,
        height: u32,
        data: Vec<u8>,
    },
}

impl Picture {
    pub fn new(image: DynamicImage) -> Self {
        Self {
            pixels: Pixels::Plain(image),
            icc: None,
            exif: None,
            xmp: None,
            cicp: None,
            jpeg: None,
            png: None,
            orientation: Orientation::NoTransforms,
            more_pages: false,
            from_lossless: false,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        match &self.pixels {
            Pixels::Plain(image) => (image.width(), image.height()),
            Pixels::Cmyk { width, height, .. } => (*width, *height),
        }
    }

    pub fn decode(mut decoder: impl ImageDecoder) -> Result<Self> {
        let mut limits = Limits::default();
        limits.max_alloc = Some(MAX_DECODED_BYTES as u64);
        decoder.set_limits(limits).map_err(invalid)?;
        let metadata = Self::metadata_only(&mut decoder);
        let image = DynamicImage::from_decoder(decoder).map_err(invalid)?;
        Ok(Self {
            pixels: Pixels::Plain(image),
            ..metadata
        })
    }

    /// Damaged metadata must not make the image unusable, so errors are ignored.
    pub fn metadata_only(decoder: &mut impl ImageDecoder) -> Self {
        Self {
            icc: decoder.icc_profile().unwrap_or_default(),
            exif: decoder
                .exif_metadata()
                .unwrap_or_default()
                .map(without_exif_prefix),
            xmp: decoder.xmp_metadata().unwrap_or_default(),
            orientation: decoder.orientation().unwrap_or(Orientation::NoTransforms),
            ..Self::new(DynamicImage::default())
        }
    }

    pub fn set_icc(&mut self, icc: Option<Vec<u8>>) {
        if let Some(extras) = &mut self.jpeg {
            extras.set_icc(icc.as_deref());
        }
        // The other color chunks describe the old colors too.
        if let Some(chunks) = &mut self.png {
            chunks.retain(|(kind, _)| !png::COLOR_CHUNKS.contains(&kind));
        }
        self.icc = icc;
    }

    /// Makes the metadata fit pixels that are upright now.
    pub fn metadata_after_edit(&mut self, cropped: bool) {
        self.orientation = Orientation::NoTransforms;
        if let Some(exif) = &mut self.exif {
            exif::after_edit(exif);
        }
        // It can hold a small copy of the whole picture, which would show the removed parts.
        if cropped && self.xmp.as_deref().is_some_and(has_thumbnail) {
            self.xmp = None;
        }
        if let Some(extras) = &mut self.jpeg {
            extras.after_edit(cropped);
        }
        if let Some(chunks) = &mut self.png {
            for (kind, content) in chunks.iter_mut() {
                if kind == b"eXIf" {
                    exif::after_edit(content);
                }
            }
            if cropped {
                chunks.retain(|(_, content)| !has_thumbnail(content));
            }
        }
    }

    /// Removes everything that does not change how the picture looks.
    pub fn strip(&mut self) {
        self.exif = None;
        self.xmp = None;
        if let Some(extras) = &mut self.jpeg {
            extras.strip();
        }
        if let Some(chunks) = &mut self.png {
            chunks.retain(|(kind, _)| png::COLOR_CHUNKS.contains(&kind) || kind == b"pHYs");
        }
    }
}

/// Adobe software stores small copies of the picture in XMP.
pub(super) fn has_thumbnail(xmp: &[u8]) -> bool {
    xmp.windows(7).any(|text| text == b"xmpGImg")
}

fn without_exif_prefix(exif: Vec<u8>) -> Vec<u8> {
    match exif.strip_prefix(b"Exif\0\0") {
        Some(rest) => rest.to_vec(),
        None => exif,
    }
}

pub(super) fn invalid(error: ImageError) -> Error {
    match error {
        ImageError::Limits(_) => too_large(),
        error => Error::InvalidInput(error.to_string()),
    }
}

pub(super) fn too_large() -> Error {
    Error::Failed("the image is too large".into())
}

pub(super) fn reader(data: &[u8]) -> Cursor<&[u8]> {
    Cursor::new(data)
}

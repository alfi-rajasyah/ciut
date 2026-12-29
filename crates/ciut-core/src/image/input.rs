//! Formats that Ciut can read but not write.

use image::{
    ExtendedColorType, ImageDecoder,
    codecs::{bmp::BmpDecoder, tiff::TiffDecoder},
};
use tiff::decoder::{Decoder, DecodingResult};

use super::picture::{Picture, Pixels, invalid, reader};
use crate::{Error, Result};

pub(super) const EXTENSIONS: [&str; 3] = ["bmp", "tif", "tiff"];

pub(super) fn is_bmp(data: &[u8]) -> bool {
    data.starts_with(b"BM")
}

pub(super) fn is_tiff(data: &[u8]) -> bool {
    // The last two are BigTIFF.
    [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
        .iter()
        .any(|signature| data.starts_with(*signature))
}

pub(super) fn decode_bmp(data: &[u8]) -> Result<Picture> {
    let picture = Picture::decode(BmpDecoder::new(reader(data)).map_err(invalid)?)?;
    Ok(Picture {
        from_lossless: true,
        ..picture
    })
}

pub(super) fn decode_tiff(data: &[u8]) -> Result<Picture> {
    let mut decoder = TiffDecoder::new(reader(data)).map_err(invalid)?;
    let picture = if decoder.original_color_type() == ExtendedColorType::Cmyk8 {
        // The `image` crate converts CMYK to RGB without the color profile.
        let (width, height) = decoder.dimensions();
        let damaged = |error: tiff::TiffError| Error::InvalidInput(error.to_string());
        let mut raw = Decoder::new(reader(data)).map_err(damaged)?;
        let DecodingResult::U8(data) = raw.read_image().map_err(damaged)? else {
            return Err(Error::Unsupported);
        };
        if data.len() != width as usize * height as usize * 4 {
            return Err(Error::InvalidInput("the image is incomplete".into()));
        }
        Picture {
            pixels: Pixels::Cmyk {
                width,
                height,
                data,
            },
            ..Picture::metadata_only(&mut decoder)
        }
    } else {
        Picture::decode(decoder)?
    };
    let more_pages = Decoder::new(reader(data)).is_ok_and(|decoder| decoder.more_images());
    Ok(Picture {
        from_lossless: true,
        more_pages,
        ..picture
    })
}

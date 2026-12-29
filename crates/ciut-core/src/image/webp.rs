use image::{DynamicImage, codecs::webp::WebPDecoder};
use webp::{Encoder, PixelLayout, WebPConfig};

use super::{
    Quality,
    picture::{Picture, Pixels, invalid, reader},
    strip,
};
use crate::{Error, Result};

/// Limit of the format, for width and height.
const MAX_SIDE: u32 = 16383;

const ICC_FLAG: u8 = 0x20;
const ALPHA_FLAG: u8 = 0x10;
const EXIF_FLAG: u8 = 0x08;
const XMP_FLAG: u8 = 0x04;

pub(super) fn is_webp(data: &[u8]) -> bool {
    data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")
}

pub(super) fn decode(data: &[u8]) -> Result<Picture> {
    let decoder = WebPDecoder::new(reader(data)).map_err(invalid)?;
    if decoder.has_animation() {
        return Err(Error::InvalidOptions(
            "animated images are not supported yet".into(),
        ));
    }
    let from_lossless = chunks(data).any(|(kind, _)| kind == *b"VP8L");
    Ok(Picture {
        from_lossless,
        ..Picture::decode(decoder)?
    })
}

pub(super) fn encode(picture: &Picture, quality: Quality) -> Result<Vec<u8>> {
    let Pixels::Plain(image) = &picture.pixels else {
        return Err(Error::Unsupported);
    };
    let (width, height) = (image.width(), image.height());
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(Error::InvalidOptions(format!(
            "a WebP image can be at most {MAX_SIDE} pixels wide or high"
        )));
    }
    let mut config = WebPConfig::new().map_err(|()| failed())?;
    config.thread_level = 1;
    match quality {
        Quality::Lossless => {
            config.lossless = 1;
            config.quality = 75.0;
            // Keep the color of transparent pixels.
            config.exact = 1;
        }
        Quality::Lossy(quality) => {
            config.quality = f32::from(quality);
            config.use_sharp_yuv = 1;
        }
    }

    let alpha = image.color().has_alpha();
    let encoded = if alpha {
        let pixels = image.to_rgba8();
        Encoder::new(&pixels, PixelLayout::Rgba, width, height).encode_advanced(&config)
    } else {
        // Borrows the pixels if they already have this type.
        let converted;
        let pixels = match image {
            DynamicImage::ImageRgb8(pixels) => pixels,
            other => {
                converted = other.to_rgb8();
                &converted
            }
        };
        Encoder::new(pixels, PixelLayout::Rgb, width, height).encode_advanced(&config)
    };
    let encoded = encoded.map_err(|_| failed())?;
    Ok(with_metadata(&encoded, picture, alpha))
}

/// Removes metadata without a change to the pixels.
pub(super) fn strip(data: &[u8]) -> Vec<u8> {
    let exif = chunks(data)
        .find(|(kind, _)| kind == b"EXIF")
        .and_then(|(_, exif)| strip::needed_exif(exif.strip_prefix(b"Exif\0\0").unwrap_or(exif)));
    let mut file = b"RIFF\0\0\0\0WEBP".to_vec();
    for (kind, content) in chunks(data) {
        match &kind {
            b"VP8X" => {
                let mut header = content.to_vec();
                if let Some(flags) = header.first_mut() {
                    *flags &= !(EXIF_FLAG | XMP_FLAG);
                    if exif.is_some() {
                        *flags |= EXIF_FLAG;
                    }
                }
                push_chunk(&mut file, kind, &header);
            }
            b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ANMF" | b"ICCP" => {
                push_chunk(&mut file, kind, content);
            }
            _ => {}
        }
    }
    if let Some(exif) = &exif {
        push_chunk(&mut file, *b"EXIF", exif);
    }
    set_size(&mut file);
    file
}

fn set_size(file: &mut [u8]) {
    let size = file.len() as u32 - 8;
    file[4..8].copy_from_slice(&size.to_le_bytes());
}

fn failed() -> Error {
    Error::Failed("WebP encoding failed".into())
}

/// Puts the metadata of `picture` around the image data of a simple WebP file.
fn with_metadata(encoded: &[u8], picture: &Picture, alpha: bool) -> Vec<u8> {
    let metadata = [
        (*b"ICCP", ICC_FLAG, &picture.icc),
        (*b"EXIF", EXIF_FLAG, &picture.exif),
        (*b"XMP ", XMP_FLAG, &picture.xmp),
    ];
    if metadata.iter().all(|(_, _, content)| content.is_none()) {
        return encoded.to_vec();
    }
    let Pixels::Plain(image) = &picture.pixels else {
        unreachable!("CMYK was rejected before")
    };
    let mut flags = if alpha { ALPHA_FLAG } else { 0 };
    for (_, flag, content) in &metadata {
        if content.is_some() {
            flags |= flag;
        }
    }
    let mut header = vec![flags, 0, 0, 0];
    header.extend(&(image.width() - 1).to_le_bytes()[..3]);
    header.extend(&(image.height() - 1).to_le_bytes()[..3]);

    // The order is fixed: header, color profile, image, other metadata.
    let mut file = b"RIFF\0\0\0\0WEBP".to_vec();
    push_chunk(&mut file, *b"VP8X", &header);
    let [(icc_kind, _, icc), others @ ..] = metadata;
    if let Some(icc) = icc {
        push_chunk(&mut file, icc_kind, icc);
    }
    for (kind, content) in chunks(encoded).filter(|(kind, _)| kind != b"VP8X") {
        push_chunk(&mut file, kind, content);
    }
    for (kind, _, content) in others {
        if let Some(content) = content {
            push_chunk(&mut file, kind, content);
        }
    }
    set_size(&mut file);
    file
}

fn push_chunk(file: &mut Vec<u8>, kind: [u8; 4], content: &[u8]) {
    file.extend(kind);
    file.extend((content.len() as u32).to_le_bytes());
    file.extend(content);
    if content.len() % 2 == 1 {
        file.push(0);
    }
}

/// The chunks of a WebP file. Stops at the first one that is not complete.
fn chunks(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = data.get(12..).unwrap_or_default();
    std::iter::from_fn(move || {
        let kind = *rest.first_chunk::<4>()?;
        let length = u32::from_le_bytes(*rest[4..].first_chunk::<4>()?) as usize;
        let content = rest.get(8..)?.get(..length)?;
        rest = rest.get(8 + length + length % 2..).unwrap_or_default();
        Some((kind, content))
    })
}

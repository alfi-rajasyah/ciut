use image::{ColorType, codecs::jpeg::JpegDecoder};
use jpeg_encoder::SamplingFactor;
use mozjpeg_rs::Subsampling;
use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};

use super::{
    Quality,
    picture::{MAX_DECODED_BYTES, Picture, Pixels, invalid, reader, too_large},
};
use crate::{Error, Result};

pub(super) const SIGNATURE: &[u8] = b"\xff\xd8\xff";

/// Limit of the format, for width and height.
const MAX_SIDE: u32 = u16::MAX as u32;

/// From this quality, colors keep the full resolution.
const FULL_CHROMA_QUALITY: u8 = 80;

/// What a JPG file holds in addition to its pixels.
#[derive(Clone, Default)]
pub(super) struct Extras {
    /// Unit, horizontal density, and vertical density, as in the file.
    density: Option<[u8; 5]>,
    /// The kind and the content of each segment.
    metadata: Vec<(u8, Vec<u8>)>,
}

pub(super) fn decode(data: &[u8]) -> Result<Picture> {
    let header = Header::read(data)?;
    let mut decoder = JpegDecoder::new(reader(data)).map_err(invalid)?;
    let picture = if header.components == 4 {
        Picture {
            pixels: decode_cmyk(data, header.adobe)?,
            ..Picture::metadata_only(&mut decoder)
        }
    } else {
        Picture::decode(decoder)?
    };
    Ok(Picture {
        jpeg: Some(header.extras),
        ..picture
    })
}

/// The `image` crate converts CMYK to RGB without the color profile.
fn decode_cmyk(data: &[u8], inverted: bool) -> Result<Pixels> {
    let damaged = |error| Error::InvalidInput(format!("{error}"));
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::CMYK);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(reader(data), options);
    decoder.decode_headers().map_err(damaged)?;
    let (width, height) = decoder.dimensions().ok_or(Error::Unsupported)?;
    if width * height > MAX_DECODED_BYTES / 4 {
        return Err(too_large());
    }
    let mut data = decoder.decode().map_err(damaged)?;
    // Adobe software stores the opposite of the ink.
    if inverted {
        data.iter_mut().for_each(|sample| *sample = 255 - *sample);
    }
    Ok(Pixels::Cmyk {
        width: width as u32,
        height: height as u32,
        data,
    })
}

pub(super) fn encode(picture: &Picture, quality: Quality) -> Result<Vec<u8>> {
    let Quality::Lossy(quality) = quality else {
        return Err(Error::InvalidOptions("JPG has no lossless mode".into()));
    };
    let (width, height) = picture.dimensions();
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(Error::InvalidOptions(format!(
            "a JPG image can be at most {MAX_SIDE} pixels wide or high"
        )));
    }
    let encoded = match &picture.pixels {
        Pixels::Cmyk { data, .. } => {
            let mut encoded = Vec::new();
            let mut encoder = jpeg_encoder::Encoder::new(&mut encoded, quality);
            encoder.set_progressive(true);
            encoder.set_optimized_huffman_tables(true);
            encoder.set_sampling_factor(SamplingFactor::F_1_1);
            encoder
                .encode(
                    data,
                    width as u16,
                    height as u16,
                    jpeg_encoder::ColorType::CmykAsYcck,
                )
                .map(|()| encoded)
                .ok()
        }
        Pixels::Plain(image) => {
            let encoder = mozjpeg_rs::Encoder::progressive_balanced()
                .quality(quality)
                .subsampling(if quality >= FULL_CHROMA_QUALITY {
                    Subsampling::S444
                } else {
                    Subsampling::S420
                });
            match image.color() {
                ColorType::L8 => encoder.encode_gray(image.as_bytes(), width, height),
                ColorType::Rgb8 => encoder.encode_rgb(image.as_bytes(), width, height),
                _ => encoder.encode_rgb(&image.to_rgb8(), width, height),
            }
            .ok()
        }
    }
    .ok_or_else(|| Error::Failed("JPG encoding failed".into()))?;
    let extras = picture.jpeg.clone().unwrap_or_default();
    Ok(with_metadata(&encoded, &extras))
}

/// Adds the metadata after the JFIF segment, which both encoders write first.
fn with_metadata(encoded: &[u8], extras: &Extras) -> Vec<u8> {
    const JFIF_END: usize = 20;
    let (start, rest) = encoded.split_at(JFIF_END);
    let mut file = start.to_vec();
    if let Some(density) = &extras.density {
        file[13..18].copy_from_slice(density);
    }
    for (kind, content) in &extras.metadata {
        file.extend([0xff, *kind]);
        file.extend((content.len() as u16 + 2).to_be_bytes());
        file.extend(content);
    }
    file.extend(rest);
    file
}

/// The parts of a JPEG file that the decoder does not pass on.
struct Header {
    components: u8,
    /// Adobe software wrote the file.
    adobe: bool,
    extras: Extras,
}

impl Header {
    fn read(data: &[u8]) -> Result<Self> {
        let damaged = || Error::InvalidInput("the image is incomplete".into());
        let mut header = Self {
            components: 0,
            adobe: false,
            extras: Extras::default(),
        };
        let mut rest = &data[2..];
        loop {
            // A segment is 0xFF (repeated as padding), its kind, and a length that counts itself.
            let kind = match rest {
                [0xff, 0xff, ..] => {
                    rest = &rest[1..];
                    continue;
                }
                [0xff, kind, ..] => *kind,
                _ => return Err(damaged()),
            };
            let length = match rest {
                [_, _, high, low, ..] => usize::from(u16::from_be_bytes([*high, *low])),
                _ => return Err(damaged()),
            };
            let content = rest.get(4..2 + length).ok_or_else(damaged)?;
            rest = &rest[2 + length..];

            match kind {
                // Start of the pixels. The decoder fills missing pixels with gray, so a file
                // without an end marker must stop here.
                0xda => {
                    let complete = rest.windows(2).any(|pair| pair == [0xff, 0xd9]);
                    return if complete { Ok(header) } else { Err(damaged()) };
                }
                0xc0..=0xcf if !matches!(kind, 0xc4 | 0xc8 | 0xcc) => {
                    header.components = *content.get(5).ok_or_else(damaged)?;
                }
                0xe0 => header.extras.density = density(content),
                // Positions of extra images in the original file, which are wrong afterwards.
                0xe2 if content.starts_with(b"MPF\0") => {}
                // The encoder writes its own.
                0xee => header.adobe |= content.starts_with(b"Adobe"),
                0xe1..=0xef | 0xfe => header.extras.metadata.push((kind, content.to_vec())),
                _ => {}
            }
        }
    }
}

fn density(jfif: &[u8]) -> Option<[u8; 5]> {
    let content = jfif.strip_prefix(b"JFIF\0")?;
    content.get(2..)?.first_chunk().copied()
}

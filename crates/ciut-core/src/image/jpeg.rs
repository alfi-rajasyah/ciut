use image::{ColorType, codecs::jpeg::JpegDecoder};
use jpeg_encoder::SamplingFactor;
use mozjpeg_rs::Subsampling;
use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};

use super::{
    Quality, color, exif,
    picture::{MAX_DECODED_BYTES, Picture, Pixels, has_thumbnail, invalid, reader, too_large},
    strip,
};
use crate::{Error, Result};

pub(super) const SIGNATURE: &[u8] = b"\xff\xd8\xff";

/// Limit of the format, for width and height.
const MAX_SIDE: u32 = u16::MAX as u32;

/// From this quality, colors keep the full resolution.
pub(super) const FULL_CHROMA_QUALITY: u8 = 80;

/// What a JPG file holds in addition to its pixels.
#[derive(Clone, Default)]
pub(super) struct Extras {
    /// Unit, horizontal density, and vertical density, as in the file.
    pub density: Option<[u8; 5]>,
    /// The kind and the content of each segment.
    metadata: Vec<(u8, Vec<u8>)>,
}

/// Kinds of segments.
const APP1: u8 = 0xe1;
const APP2: u8 = 0xe2;
const APP13: u8 = 0xed;

const EXIF: &[u8] = b"Exif\0\0";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ICC: &[u8] = b"ICC_PROFILE\0";

/// Largest content of a segment.
const MAX_CONTENT: usize = 65533;

impl Extras {
    /// For a picture that comes from another format. Metadata that is too large is left out.
    fn from_picture(picture: &Picture) -> Self {
        let mut extras = Self::default();
        for (prefix, content) in [(EXIF, &picture.exif), (XMP, &picture.xmp)] {
            if let Some(content) = content
                && prefix.len() + content.len() <= MAX_CONTENT
            {
                extras.metadata.push((APP1, [prefix, content].concat()));
            }
        }
        extras.set_icc(picture.icc.as_deref());
        extras
    }

    pub fn set_icc(&mut self, icc: Option<&[u8]>) {
        self.metadata
            .retain(|(_, content)| !content.starts_with(ICC));
        // Each part has its number, from 1, and the number of parts.
        let parts = icc.unwrap_or_default().chunks(MAX_CONTENT - ICC.len() - 2);
        let Ok(count) = u8::try_from(parts.len()) else {
            return;
        };
        for (number, part) in (1..=count).zip(parts) {
            let content = [ICC, &[number, count], part].concat();
            self.metadata.push((APP2, content));
        }
    }

    pub fn after_edit(&mut self, cropped: bool) {
        for (_, content) in &mut self.metadata {
            if content.starts_with(EXIF) {
                exif::after_edit(&mut content[EXIF.len()..]);
            }
        }
        if cropped {
            // Both can hold a small copy of the whole picture.
            self.metadata
                .retain(|(kind, content)| *kind != APP13 && !has_thumbnail(content));
        }
    }

    pub fn strip(&mut self) {
        self.metadata
            .retain(|(_, content)| content.starts_with(ICC));
    }
}

/// Removes metadata without a change to the pixels.
pub(crate) fn strip(data: &[u8]) -> Result<Vec<u8>> {
    if !data.starts_with(SIGNATURE) {
        return Err(incomplete());
    }
    let mut file = data[..2].to_vec();
    let mut orientation = None;
    let mut segments = Segments { rest: &data[2..] };
    loop {
        let Some((kind, content)) = segments.next()? else {
            // The end marker. Some cameras store more images after it.
            file.extend([0xff, 0xd9]);
            break;
        };
        let keep = match kind {
            0xe0 => match content.get(..12) {
                Some(jfif) if jfif.starts_with(b"JFIF\0") => {
                    // The last two numbers are the size of a thumbnail.
                    push_segment(&mut file, kind, &[jfif, &[0, 0]].concat());
                    false
                }
                _ => false,
            },
            APP1 => {
                if let Some(exif) = content.strip_prefix(EXIF) {
                    orientation = orientation.or(strip::needed_exif(exif));
                }
                false
            }
            APP2 => content.starts_with(ICC),
            // Adobe: how the colors are stored.
            0xee => content.starts_with(b"Adobe"),
            0xe3..=0xef | 0xfe => false,
            _ => true,
        };
        if !keep {
            continue;
        }
        // The first segment that is not metadata. EXIF must be in front of it.
        if !matches!(kind, 0xe0..=0xef)
            && let Some(exif) = orientation.take()
        {
            push_segment(&mut file, APP1, &[EXIF, &exif].concat());
        }
        push_segment(&mut file, kind, content);
        if kind == START_OF_SCAN {
            file.extend(segments.scan()?);
        }
    }
    Ok(file)
}

fn push_segment(file: &mut Vec<u8>, kind: u8, content: &[u8]) {
    file.extend([0xff, kind]);
    file.extend((content.len() as u16 + 2).to_be_bytes());
    file.extend(content);
}

const START_OF_SCAN: u8 = 0xda;

fn incomplete() -> Error {
    Error::InvalidInput("the image is incomplete".into())
}

/// Reads the segments of a JPG file, from after its first marker.
struct Segments<'a> {
    rest: &'a [u8],
}

impl<'a> Segments<'a> {
    /// The kind and the content of the next segment, or `None` at the end of the image.
    fn next(&mut self) -> Result<Option<(u8, &'a [u8])>> {
        // A segment is 0xFF (repeated as padding), its kind, and a length that counts itself.
        while let [0xff, 0xff, ..] = self.rest {
            self.rest = &self.rest[1..];
        }
        match self.rest {
            [0xff, 0xd9, ..] => Ok(None),
            [0xff, kind, high, low, ..] => {
                let length = usize::from(u16::from_be_bytes([*high, *low]));
                let content = self.rest.get(4..2 + length).ok_or_else(incomplete)?;
                self.rest = &self.rest[2 + length..];
                Ok(Some((*kind, content)))
            }
            _ => Err(incomplete()),
        }
    }

    /// The compressed pixels after a start of scan.
    fn scan(&mut self) -> Result<&'a [u8]> {
        // In the pixels, 0xFF is followed by 0 or a restart marker.
        let end = self
            .rest
            .windows(2)
            .position(|pair| pair[0] == 0xff && !matches!(pair[1], 0 | 0xd0..=0xd7 | 0xff))
            .ok_or_else(incomplete)?;
        let (scan, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(scan)
    }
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

/// Whether Adobe software stored the opposite of the ink.
pub(super) fn is_inverted_cmyk(data: &[u8]) -> Result<bool> {
    let header = Header::read(data)?;
    Ok(header.components == 4 && header.adobe)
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
                color if color.has_alpha() => {
                    encoder.encode_rgb(color::on_white(image).as_bytes(), width, height)
                }
                color if color.has_color() => encoder.encode_rgb(&image.to_rgb8(), width, height),
                _ => encoder.encode_gray(&image.to_luma8(), width, height),
            }
            .ok()
        }
    }
    .ok_or_else(|| Error::Failed("JPG encoding failed".into()))?;
    let extras = picture
        .jpeg
        .clone()
        .unwrap_or_else(|| Extras::from_picture(picture));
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
        push_segment(&mut file, *kind, content);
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
        let mut header = Self {
            components: 0,
            adobe: false,
            extras: Extras::default(),
        };
        let mut segments = Segments { rest: &data[2..] };
        while let Some((kind, content)) = segments.next()? {
            match kind {
                // Start of the pixels. The decoder fills missing pixels with gray, so a file
                // without an end marker must stop here.
                START_OF_SCAN => {
                    let complete = segments.rest.windows(2).any(|pair| pair == [0xff, 0xd9]);
                    return if complete {
                        Ok(header)
                    } else {
                        Err(incomplete())
                    };
                }
                0xc0..=0xcf if !matches!(kind, 0xc4 | 0xc8 | 0xcc) => {
                    header.components = *content.get(5).ok_or_else(incomplete)?;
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
        Err(incomplete())
    }
}

fn density(jfif: &[u8]) -> Option<[u8; 5]> {
    let content = jfif.strip_prefix(b"JFIF\0")?;
    content.get(2..)?.first_chunk().copied()
}

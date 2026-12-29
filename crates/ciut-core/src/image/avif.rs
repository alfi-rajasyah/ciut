use std::ops::Range;

use av1oxide::avif::{AvifDecodeConfig, AvifPrepared};
use image::DynamicImage;
use ravif::{Encoder, Img, MatrixCoefficients, PixelRange};
use rgb::FromSlice;

use super::{
    Quality,
    picture::{MAX_DECODED_BYTES, Picture, Pixels, too_large},
};
use crate::{Error, Result};

/// 1 is slowest. Below 6 the time grows much faster than the size shrinks.
const SPEED: u8 = 6;

/// Values of ITU-T H.273.
const UNSPECIFIED: u16 = 2;
const SRGB: (u16, u16) = (1, 13);
const BT601: u16 = 6;

/// HEIC files use the same container, so the brand decides.
pub(super) fn is_avif(data: &[u8]) -> bool {
    let Some(length) = data.first_chunk::<4>() else {
        return false;
    };
    let length = u32::from_be_bytes(*length) as usize;
    data.get(4..8) == Some(b"ftyp")
        && data.get(8..length).is_some_and(|brands| {
            let (brands, _) = brands.as_chunks::<4>();
            brands.contains(b"avif") || brands.contains(b"avis")
        })
}

pub(super) fn decode(data: &[u8]) -> Result<Picture> {
    if data.get(8..12) == Some(b"avis") {
        return Err(Error::InvalidOptions(
            "animated images are not supported yet".into(),
        ));
    }
    let config = AvifDecodeConfig {
        max_pixels: MAX_DECODED_BYTES as u64 / 4,
        ..AvifDecodeConfig::default()
    };
    let prepared = AvifPrepared::from_vec(data.to_vec(), &config).map_err(invalid)?;
    let info = prepared.info().clone();
    let deep = info.bit_depth != av1oxide::BitDepth::Eight;
    let bytes = u64::from(info.width) * u64::from(info.height) * if deep { 8 } else { 4 };
    if bytes > MAX_DECODED_BYTES as u64 {
        return Err(too_large());
    }
    let decoded = prepared.decode_with(&config).map_err(invalid)?;

    let (width, height) = (info.width, info.height);
    let samples = width as usize * height as usize * if info.has_alpha { 4 } else { 3 };
    let image = if deep {
        let mut pixels = vec![0u16; samples];
        let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut pixels);
        if info.has_alpha {
            decoded.write_rgba16_scaled_ne_straight_into(bytes)
        } else {
            decoded.write_rgb16_scaled_ne_into(bytes)
        }
        .map_err(invalid)?;
        if info.has_alpha {
            image::ImageBuffer::from_raw(width, height, pixels).map(DynamicImage::ImageRgba16)
        } else {
            image::ImageBuffer::from_raw(width, height, pixels).map(DynamicImage::ImageRgb16)
        }
    } else {
        let mut pixels = vec![0u8; samples];
        if info.has_alpha {
            decoded.write_rgba8_straight_into(&mut pixels)
        } else {
            decoded.write_rgb8_into(&mut pixels)
        }
        .map_err(invalid)?;
        if info.has_alpha {
            image::ImageBuffer::from_raw(width, height, pixels).map(DynamicImage::ImageRgba8)
        } else {
            image::ImageBuffer::from_raw(width, height, pixels).map(DynamicImage::ImageRgb8)
        }
    }
    .expect("the buffer has the size of the image");

    let mut exif = info.exif;
    // The decoder already rotated the pixels, and AVIF readers must ignore this value.
    if let Some(exif) = &mut exif {
        let _ = image::metadata::Orientation::remove_from_exif_chunk(exif);
    }
    let color = info.color;
    Ok(Picture {
        icc: info.icc_profile,
        exif,
        xmp: info.xmp,
        cicp: Some((color.color_primaries, color.transfer_characteristics)),
        ..Picture::new(image)
    })
}

/// The messages of the decoder are not in English, so they are not shown.
fn invalid(error: av1oxide::Error) -> Error {
    match error {
        av1oxide::Error::BudgetExceeded { .. } => too_large(),
        av1oxide::Error::Unsupported(_) => {
            Error::InvalidInput("it uses an AVIF feature that Ciut cannot read".into())
        }
        _ => Error::InvalidInput("the AVIF data cannot be read".into()),
    }
}

pub(super) fn encode(picture: &Picture, quality: Quality) -> Result<Vec<u8>> {
    let Pixels::Plain(image) = &picture.pixels else {
        return Err(Error::Unsupported);
    };
    let Quality::Lossy(quality) = quality else {
        return Err(Error::InvalidOptions("AVIF has no lossless mode".into()));
    };
    let quality = f32::from(quality);
    let encoder = Encoder::new()
        .with_quality(quality)
        // Errors at the edges of a shape are easier to see than in its colors.
        .with_alpha_quality((quality + 15.0).min(100.0))
        .with_speed(SPEED);
    let (width, height) = (image.width() as usize, image.height() as usize);
    let encoded = match image {
        DynamicImage::ImageRgb8(pixels) => {
            encoder.encode_rgb(Img::new(pixels.as_raw().as_rgb(), width, height))
        }
        DynamicImage::ImageRgb16(pixels) => encoder.encode_raw_planes_10_bit(
            width,
            height,
            pixels.pixels().map(|pixel| ycbcr(pixel.0)),
            None::<[u16; 0]>,
            PixelRange::Full,
            MatrixCoefficients::BT601,
        ),
        DynamicImage::ImageRgba16(pixels) => encoder.encode_raw_planes_10_bit(
            width,
            height,
            pixels
                .pixels()
                .map(|pixel| ycbcr([pixel.0[0], pixel.0[1], pixel.0[2]])),
            Some(pixels.pixels().map(|pixel| ten_bit(f32::from(pixel.0[3])))),
            PixelRange::Full,
            MatrixCoefficients::BT601,
        ),
        other if other.color().has_alpha() => {
            encoder.encode_rgba(Img::new(other.to_rgba8().as_raw().as_rgba(), width, height))
        }
        other => encoder.encode_rgb(Img::new(other.to_rgb8().as_raw().as_rgb(), width, height)),
    }
    .map_err(|_| Error::Failed("AVIF encoding failed".into()))?;

    // The image data is at the end of the file, first the transparency and then the color.
    let file = &encoded.avif_file;
    let (rest, color) = file.split_at(file.len() - encoded.color_byte_size);
    let alpha = &rest[rest.len() - encoded.alpha_byte_size..];
    Ok(container(
        picture,
        (image.width(), image.height()),
        color,
        (!alpha.is_empty()).then_some(alpha),
    ))
}

fn ten_bit(sample: f32) -> u16 {
    (sample * 1023.0 / 65535.0).round().clamp(0.0, 1023.0) as u16
}

/// Converts 16-bit RGB to 10-bit YCbCr (BT.601, full range).
fn ycbcr(rgb: [u16; 3]) -> [u16; 3] {
    let [r, g, b] = rgb.map(f32::from);
    let y = 0.299 * r + 0.587 * g + 0.114 * b;
    let chroma = |sample: f32, scale: f32| {
        let value = (sample - y) / scale * 1023.0 / 65535.0 + 512.0;
        value.round().clamp(0.0, 1023.0) as u16
    };
    [ten_bit(y), chroma(b, 1.772), chroma(r, 1.402)]
}

/// Builds the file around the AV1 data. The encoder library can store neither a color profile nor
/// the color space of the original.
fn container(
    picture: &Picture,
    (width, height): (u32, u32),
    color: &[u8],
    alpha: Option<&[u8]>,
) -> Vec<u8> {
    const COLOR_ID: u16 = 1;
    const ALPHA_ID: u16 = 2;
    const EXIF_ID: u16 = 3;
    const XMP_ID: u16 = 4;
    /// A reader that does not know the property must not show the image.
    const ESSENTIAL: u8 = 0x80;

    // The position of a property in this list, from 1, is its number.
    let mut properties: Vec<Vec<u8>> = Vec::new();
    let mut add = |property: Vec<u8>| {
        properties.push(property);
        properties.len() as u8
    };
    let size = add(full_box(
        b"ispe",
        0,
        &[&width.to_be_bytes(), &height.to_be_bytes()],
    ));
    // 10 bits, 4:4:4, any level.
    let mut color_properties = vec![
        size,
        add(make_box(b"av1C", &[&[0x81, 0x3f, 0x40, 0]])) | ESSENTIAL,
        add(full_box(b"pixi", 0, &[&[3, 10, 10, 10]])),
    ];
    let (primaries, transfer) = picture.cicp.unwrap_or(if picture.icc.is_some() {
        (UNSPECIFIED, UNSPECIFIED)
    } else {
        SRGB
    });
    color_properties.push(add(make_box(
        b"colr",
        &[
            b"nclx",
            &primaries.to_be_bytes(),
            &transfer.to_be_bytes(),
            &BT601.to_be_bytes(),
            &[0x80],
        ],
    )));
    if let Some(icc) = &picture.icc {
        color_properties.push(add(make_box(b"colr", &[b"prof", icc])));
    }
    let mut associations = vec![(COLOR_ID, color_properties)];

    let mut items: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut infos = vec![item_info(COLOR_ID, b"av01", b"")];
    let mut references = Vec::new();
    let mut reference = |kind: &[u8; 4], from: u16| {
        references.push(make_box(
            kind,
            &[
                &from.to_be_bytes(),
                &1u16.to_be_bytes(),
                &COLOR_ID.to_be_bytes(),
            ],
        ));
    };
    if let Some(exif) = &picture.exif {
        infos.push(item_info(EXIF_ID, b"Exif", b""));
        reference(b"cdsc", EXIF_ID);
        // The first four bytes are the distance to the TIFF header.
        items.push((EXIF_ID, [&[0; 4], exif.as_slice()].concat()));
    }
    if let Some(xmp) = &picture.xmp {
        infos.push(item_info(XMP_ID, b"mime", b"application/rdf+xml\0"));
        reference(b"cdsc", XMP_ID);
        items.push((XMP_ID, xmp.clone()));
    }
    if let Some(alpha) = alpha {
        infos.push(item_info(ALPHA_ID, b"av01", b""));
        reference(b"auxl", ALPHA_ID);
        associations.push((
            ALPHA_ID,
            vec![
                size,
                // 10 bits, one channel.
                add(make_box(b"av1C", &[&[0x81, 0x1f, 0x5c, 0]])) | ESSENTIAL,
                add(full_box(
                    b"auxC",
                    0,
                    &[b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha\0"],
                )),
                add(full_box(b"pixi", 0, &[&[1, 10]])),
            ],
        ));
        items.push((ALPHA_ID, alpha.to_vec()));
    }
    items.push((COLOR_ID, color.to_vec()));

    let mut association = (associations.len() as u32).to_be_bytes().to_vec();
    for (id, numbers) in &associations {
        association.extend(id.to_be_bytes());
        association.push(numbers.len() as u8);
        association.extend(numbers);
    }
    let start = make_box(b"ftyp", &[b"avif\0\0\0\0avifmif1miafMA1A"]);
    let meta = |first_item: usize| {
        // Offsets and lengths have four bytes.
        let mut locations = vec![0x44, 0];
        locations.extend((items.len() as u16).to_be_bytes());
        let mut offset = first_item;
        for (id, content) in &items {
            locations.extend(id.to_be_bytes());
            locations.extend([0, 0, 0, 1]);
            locations.extend((offset as u32).to_be_bytes());
            locations.extend((content.len() as u32).to_be_bytes());
            offset += content.len();
        }
        let mut parts = vec![
            full_box(b"hdlr", 0, &[&[0; 4], b"pict", &[0; 13]]),
            full_box(b"pitm", 0, &[&COLOR_ID.to_be_bytes()]),
            full_box(b"iloc", 0, &[&locations]),
            full_box(
                b"iinf",
                0,
                &[&(infos.len() as u16).to_be_bytes(), &infos.concat()],
            ),
        ];
        if !references.is_empty() {
            parts.push(full_box(b"iref", 0, &[&references.concat()]));
        }
        parts.push(make_box(
            b"iprp",
            &[
                &make_box(b"ipco", &[&properties.concat()]),
                &full_box(b"ipma", 0, &[&association]),
            ],
        ));
        full_box(b"meta", 0, &[&parts.concat()])
    };
    // The size of the metadata does not depend on the offsets in it.
    let first_item = start.len() + meta(0).len() + 8;
    let content: Vec<&[u8]> = items.iter().map(|(_, content)| &content[..]).collect();
    [start, meta(first_item), make_box(b"mdat", &content)].concat()
}

fn item_info(id: u16, kind: &[u8; 4], content_type: &[u8]) -> Vec<u8> {
    full_box(
        b"infe",
        2,
        &[&id.to_be_bytes(), &[0, 0], kind, b"\0", content_type],
    )
}

fn make_box(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let length: usize = parts.iter().map(|part| part.len()).sum();
    let mut data = Vec::with_capacity(length + 8);
    data.extend((length as u32 + 8).to_be_bytes());
    data.extend(kind);
    for part in parts {
        data.extend(*part);
    }
    data
}

/// A box with a version and empty flags.
fn full_box(kind: &[u8; 4], version: u8, parts: &[&[u8]]) -> Vec<u8> {
    let version = [version, 0, 0, 0];
    let parts: Vec<&[u8]> = std::iter::once(&version[..])
        .chain(parts.iter().copied())
        .collect();
    make_box(kind, &parts)
}

/// Overwrites metadata without a change to the pixels. The file keeps its size, because it stores
/// the position of every part.
pub(super) fn strip(data: &[u8]) -> Result<Vec<u8>> {
    let unreadable = || Error::InvalidInput("the AVIF data cannot be read".into());
    let mut file = data.to_vec();
    for part in boxes(data, 0..data.len()) {
        match &part.kind {
            b"meta" => {
                for (range, kind) in metadata_items(data, part.content).ok_or_else(unreadable)? {
                    let content = file.get_mut(range).ok_or_else(unreadable)?;
                    let (empty, filler): (&[u8], u8) = if kind == *b"Exif" {
                        (b"\0\0\0\0MM\0*\0\0\0\x08\0\0\0\0\0\0", 0)
                    } else {
                        (b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>", b' ')
                    };
                    content.fill(filler);
                    if let Some(start) = content.get_mut(..empty.len()) {
                        start.copy_from_slice(empty);
                    }
                }
            }
            // Data of a single program, such as edit history.
            b"uuid" => {
                file[part.start + 4..part.start + 8].copy_from_slice(b"free");
                file[part.content].fill(0);
            }
            _ => {}
        }
    }
    Ok(file)
}

struct Part {
    start: usize,
    kind: [u8; 4],
    content: Range<usize>,
}

/// The boxes in a part of the file. Stops at the first one that is not complete.
fn boxes(data: &[u8], range: Range<usize>) -> impl Iterator<Item = Part> {
    let mut start = range.start;
    std::iter::from_fn(move || {
        let rest = data.get(start..range.end)?;
        let short = u32::from_be_bytes(*rest.first_chunk()?);
        let kind = *rest.get(4..)?.first_chunk()?;
        let (header, length) = match short {
            0 => (8, rest.len()),
            1 => {
                let length = u64::from_be_bytes(*rest.get(8..)?.first_chunk()?);
                (16, usize::try_from(length).ok()?)
            }
            length => (8, length as usize),
        };
        if length < header || length > rest.len() {
            return None;
        }
        let part = Part {
            start,
            kind,
            content: start + header..start + length,
        };
        start += length;
        Some(part)
    })
}

/// Where the EXIF and XMP items are, from the content of the `meta` box.
fn metadata_items(data: &[u8], meta: Range<usize>) -> Option<Vec<(Range<usize>, [u8; 4])>> {
    // After the version and flags.
    let inside = meta.start + 4..meta.end;
    let find = |kind: &[u8; 4]| {
        boxes(data, inside.clone())
            .find(|part| part.kind == *kind)
            .map(|part| part.content)
    };

    let mut kinds = Vec::new();
    let infos = find(b"iinf")?;
    let count_size = if data.get(infos.start)? == &0 { 2 } else { 4 };
    for info in boxes(data, infos.start + 4 + count_size..infos.end) {
        let mut fields = Fields(data.get(info.content)?);
        let version = fields.number(1)?;
        fields.number(3)?;
        let id = fields.number(if version >= 3 { 4 } else { 2 })?;
        fields.number(2)?;
        let kind = *fields.0.first_chunk::<4>()?;
        if [*b"Exif", *b"mime"].contains(&kind) {
            kinds.push((id, kind));
        }
    }
    if kinds.is_empty() {
        return Some(Vec::new());
    }

    let mut fields = Fields(data.get(find(b"iloc")?)?);
    let version = fields.number(1)?;
    fields.number(3)?;
    let sizes = fields.number(2)? as usize;
    let size = |shift: usize| (sizes >> shift) & 15;
    let (offset_size, length_size, base_size) = (size(12), size(8), size(4));
    let index_size = if version > 0 { size(0) } else { 0 };
    let id_size = if version >= 2 { 4 } else { 2 };
    let mut found = Vec::new();
    for _ in 0..fields.number(id_size)? {
        let id = fields.number(id_size)?;
        let method = if version > 0 {
            fields.number(2)? & 15
        } else {
            0
        };
        fields.number(2)?;
        let base = fields.number(base_size)?;
        for _ in 0..fields.number(2)? {
            fields.number(index_size)?;
            let start = base.checked_add(fields.number(offset_size)?)?;
            let length = fields.number(length_size)?;
            let Some((_, kind)) = kinds.iter().find(|(known, _)| *known == id) else {
                continue;
            };
            let origin = match method {
                0 => 0,
                1 => find(b"idat")?.start as u64,
                _ => return None,
            };
            let start = usize::try_from(start.checked_add(origin)?).ok()?;
            let end = start.checked_add(usize::try_from(length).ok()?)?;
            if length == 0 || end > data.len() {
                return None;
            }
            found.push((start..end, *kind));
        }
    }
    // Every item must be found, or some metadata would stay.
    (found.len() >= kinds.len()).then_some(found)
}

struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    /// Reads a number of `size` bytes, from 0 to 8.
    fn number(&mut self, size: usize) -> Option<u64> {
        let (bytes, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        Some(
            bytes
                .iter()
                .fold(0, |number, byte| (number << 8) | u64::from(*byte)),
        )
    }
}

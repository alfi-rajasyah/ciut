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

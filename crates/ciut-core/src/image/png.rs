use image::{ColorType as Pixel, DynamicImage, codecs::png::PngDecoder};
use oxipng::{BitDepth, ColorType, Options, PngError, RawImage, StripChunks};

use super::{
    Quality,
    picture::{MAX_DECODED_BYTES, Picture, Pixels, invalid, reader, too_large},
    strip,
};
use crate::{Error, Result};

pub(super) const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Chunks that stay correct when the pixels are stored in another way.
const PORTABLE_CHUNKS: [&[u8; 4]; 12] = [
    b"cICP", b"iCCP", b"sRGB", b"gAMA", b"cHRM", b"pHYs", b"eXIf", b"tEXt", b"zTXt", b"iTXt",
    b"tIME", b"caBX",
];

/// Chunks that say what the colors mean.
pub(super) const COLOR_CHUNKS: [&[u8; 4]; 5] = [b"cICP", b"iCCP", b"sRGB", b"gAMA", b"cHRM"];

/// Mean squared error (0 to 65025) of the color samples, about 36 dB. The noise of dithering is
/// hard to see below this.
const MAX_PALETTE_ERROR: f64 = 16.0;

/// How long to search for a smaller file with the same pixels.
#[derive(Clone, Copy)]
pub(super) enum Effort {
    Low = 1,
    Medium = 3,
    High = 5,
}

/// Makes the file smaller and keeps every pixel, every chunk, and an animation.
pub(super) fn optimize(data: &[u8], effort: Effort) -> Result<Vec<u8>> {
    oxipng::optimize_from_memory(data, &options(effort)).map_err(|error| match error {
        PngError::InflatedDataTooLong(_) => too_large(),
        error => Error::InvalidInput(error.to_string()),
    })
}

fn options(effort: Effort) -> Options {
    Options {
        strip: StripChunks::None,
        max_decompressed_size: Some(MAX_DECODED_BYTES),
        ..Options::from_preset(effort as u8)
    }
}

pub(super) fn is_animated(data: &[u8]) -> bool {
    chunks(data).any(|(kind, _)| kind == *b"acTL")
}

/// Whether the file has 256 colors or fewer already.
pub(super) fn has_palette(data: &[u8]) -> bool {
    chunks(data).any(|(kind, header)| kind == *b"IHDR" && header.get(9) == Some(&3))
}

pub(super) fn decode(data: &[u8]) -> Result<Picture> {
    let picture = Picture::decode(PngDecoder::new(reader(data)).map_err(invalid)?)?;
    let portable = chunks(data)
        .filter(|(kind, _)| PORTABLE_CHUNKS.contains(&kind))
        .map(|(kind, content)| (kind, content.to_vec()))
        .collect();
    // Color primaries, transfer function, matrix, and range.
    let cicp = chunks(data)
        .find(|(kind, _)| kind == b"cICP")
        .and_then(|(_, content)| Some((u16::from(*content.first()?), u16::from(*content.get(1)?))));
    Ok(Picture {
        cicp,
        png: Some(portable),
        from_lossless: true,
        ..picture
    })
}

/// A lossy quality is a number of colors: 100 is the maximum of 256 colors.
pub(super) fn encode(picture: &Picture, quality: Quality) -> Result<Vec<u8>> {
    let image = match (&picture.pixels, quality) {
        (Pixels::Cmyk { .. }, _) => return Err(Error::Unsupported),
        (Pixels::Plain(image), Quality::Lossless) => full_color(image),
        // A palette has colors, so the profile of a gray image would not fit.
        (Pixels::Plain(image), _) if !image.color().has_color() && picture.icc.is_some() => {
            full_color(image)
        }
        (Pixels::Plain(image), Quality::Lossy(quality)) => palette(image, colors(quality)),
    };
    let mut image = image.map_err(|_| failed())?;
    if let Some(chunks) = &picture.png {
        for (kind, content) in chunks {
            image.add_png_chunk(*kind, content.clone());
        }
    } else {
        add_metadata(&mut image, picture);
    }
    image
        .create_optimized_png(&options(Effort::Medium))
        .map_err(|_| failed())
}

/// For a picture that comes from another format.
fn add_metadata(image: &mut RawImage, picture: &Picture) {
    if let Some(icc) = &picture.icc {
        image.add_icc_profile(icc);
    }
    if let Some(exif) = &picture.exif {
        image.add_png_chunk(*b"eXIf", exif.clone());
    }
    if let Some(xmp) = &picture.xmp {
        // Not compressed, no language, and no translated keyword.
        let text = [&b"XML:com.adobe.xmp\0\0\0\0\0"[..], xmp].concat();
        image.add_png_chunk(*b"iTXt", text);
    }
}

/// Adds the number of pixels per meter to a file that has none.
pub(super) fn insert_density(file: &mut Vec<u8>, per_meter: u32) {
    let [a, b, c, d] = per_meter.to_be_bytes();
    let mut chunk = Vec::new();
    push_chunk(&mut chunk, *b"pHYs", &[a, b, c, d, a, b, c, d, 1]);
    // After the signature and the header, which always have the same size.
    file.splice(33..33, chunk);
}

/// Removes metadata without a change to the pixels.
pub(super) fn strip(data: &[u8]) -> Vec<u8> {
    /// Everything that changes how the picture looks, also as an animation.
    const NEEDED: [&[u8; 4]; 15] = [
        b"tRNS", b"cICP", b"iCCP", b"sRGB", b"gAMA", b"cHRM", b"sBIT", b"pHYs", b"mDCV", b"mDCv",
        b"cLLI", b"cLLi", b"acTL", b"fcTL", b"fdAT",
    ];
    let mut file = SIGNATURE.to_vec();
    let mut exif = chunks(data)
        .find(|(kind, _)| kind == b"eXIf")
        .and_then(|(_, exif)| strip::needed_exif(exif));
    for (kind, content) in chunks(data) {
        // Chunks that every reader must understand start with an uppercase letter.
        let critical = kind[0].is_ascii_uppercase();
        if !critical && !NEEDED.contains(&&kind) {
            continue;
        }
        if kind == *b"IDAT"
            && let Some(exif) = exif.take()
        {
            push_chunk(&mut file, *b"eXIf", &exif);
        }
        push_chunk(&mut file, kind, content);
        if kind == *b"IEND" {
            break;
        }
    }
    file
}

fn push_chunk(file: &mut Vec<u8>, kind: [u8; 4], content: &[u8]) {
    file.extend((content.len() as u32).to_be_bytes());
    let start = file.len();
    file.extend(kind);
    file.extend(content);
    let checksum = crc32fast::hash(&file[start..]);
    file.extend(checksum.to_be_bytes());
}

fn failed() -> Error {
    Error::Failed("PNG encoding failed".into())
}

fn full_color(image: &DynamicImage) -> Result<RawImage, PngError> {
    let gray = ColorType::Grayscale {
        transparent_shade: None,
    };
    let rgb = ColorType::RGB {
        transparent_color: None,
    };
    // PNG stores the high byte first.
    let deep = || {
        let samples: &[u16] = bytemuck::cast_slice(image.as_bytes());
        samples.iter().flat_map(|s| s.to_be_bytes()).collect()
    };
    let (color, depth, data) = match image.color() {
        Pixel::L8 => (gray, BitDepth::Eight, image.as_bytes().to_vec()),
        Pixel::La8 => (
            ColorType::GrayscaleAlpha,
            BitDepth::Eight,
            image.as_bytes().to_vec(),
        ),
        Pixel::Rgb8 => (rgb, BitDepth::Eight, image.as_bytes().to_vec()),
        Pixel::L16 => (gray, BitDepth::Sixteen, deep()),
        Pixel::La16 => (ColorType::GrayscaleAlpha, BitDepth::Sixteen, deep()),
        Pixel::Rgb16 => (rgb, BitDepth::Sixteen, deep()),
        Pixel::Rgba16 => (ColorType::RGBA, BitDepth::Sixteen, deep()),
        _ => (
            ColorType::RGBA,
            BitDepth::Eight,
            image.to_rgba8().into_raw(),
        ),
    };
    RawImage::new(image.width(), image.height(), color, depth, data)
}

/// From 4 to 256 colors. Each step of 14 halves the number.
fn colors(quality: u8) -> i32 {
    let bits = 8.0 - f32::from(100 - quality.min(100)) / 14.0;
    bits.exp2().round().clamp(4.0, 256.0) as i32
}

fn palette(image: &DynamicImage, colors: i32) -> Result<RawImage, PngError> {
    let pixels = image.to_rgba8();
    let (indexes, palette) = quantize(&pixels, colors);
    RawImage::new(
        image.width(),
        image.height(),
        ColorType::Indexed {
            palette: palette.iter().map(|color| (*color).into()).collect(),
        },
        BitDepth::Eight,
        indexes,
    )
}

fn quantize(pixels: &image::RgbaImage, colors: i32) -> (Vec<u8>, Vec<[u8; 4]>) {
    let (width, height) = (pixels.width() as usize, pixels.height() as usize);
    let input = quantizr::Image::new(pixels.as_raw(), width, height)
        .expect("the buffer has the size of the image");
    let mut options = quantizr::Options::default();
    options
        .set_max_colors(colors)
        .expect("from 4 to 256 colors are valid");
    let result = quantizr::QuantizeResult::quantize(&input, &options);
    let mut indexes = vec![0; width * height];
    result
        .remap_image(&input, &mut indexes)
        .expect("the buffer has the size of the image");
    let palette = result.get_palette();
    let colors = palette.entries[..palette.count as usize]
        .iter()
        .map(|color| [color.r, color.g, color.b, color.a])
        .collect();
    (indexes, colors)
}

/// Whether 256 colors are enough for this image to look the same.
pub(super) fn fits_palette(picture: &Picture) -> bool {
    let Pixels::Plain(image) = &picture.pixels else {
        return false;
    };
    if image.color().bytes_per_pixel() > 4 {
        // The author chose 16 bits for a reason.
        return false;
    }
    let pixels = image.to_rgba8();
    let (indexes, palette) = quantize(&pixels, 256);
    let error: f64 = pixels
        .pixels()
        .zip(&indexes)
        .map(|(pixel, index)| {
            let color = palette[usize::from(*index)];
            let premultiply = |sample: u8, alpha: u8| f64::from(sample) * f64::from(alpha) / 255.0;
            (0..3)
                .map(|i| premultiply(pixel[i], pixel[3]) - premultiply(color[i], color[3]))
                .map(|difference| difference * difference)
                .sum::<f64>()
        })
        .sum();
    error / (pixels.as_raw().len() as f64 * 0.75) <= MAX_PALETTE_ERROR
}

/// The chunks of a PNG file. Stops at the first one that is not complete.
pub(super) fn chunks(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = data.get(SIGNATURE.len()..).unwrap_or_default();
    std::iter::from_fn(move || {
        let length = u32::from_be_bytes(*rest.first_chunk()?) as usize;
        let kind = *rest.get(4..)?.first_chunk()?;
        let content = rest.get(8..)?.get(..length)?;
        // The checksum has four bytes.
        rest = rest.get(12 + length..).unwrap_or_default();
        Some((kind, content))
    })
}

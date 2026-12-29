//! What the PDF engine needs from images.

use image::{
    DynamicImage, ExtendedColorType, ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    metadata::Orientation,
};
use jpeg_encoder::{PixelDensity, SamplingFactor};

use super::{
    Format, Source, color, jpeg,
    picture::{Picture, Pixels},
    png,
};
use crate::{Error, Result};

/// An image as a PDF can store it.
pub(crate) struct PdfImage {
    pub width: u32,
    pub height: u32,
    /// How a viewer must turn the pixels.
    pub orientation: Orientation,
    /// Horizontal and vertical dots per inch, if the file has them.
    pub dpi: Option<(f64, f64)>,
    pub icc: Option<Vec<u8>>,
    /// The file has more images, which are not part of this one.
    pub more_pages: bool,
    /// 1 for gray, 3 for RGB, or 4 for CMYK.
    pub channels: usize,
    pub data: Data,
}

pub(crate) enum Data {
    /// A JPG file without its metadata. `inverted` means that 0 is full ink.
    Jpeg { file: Vec<u8>, inverted: bool },
    /// Eight bits for each sample.
    Raw {
        samples: Vec<u8>,
        /// One value for each pixel. 0 is transparent.
        alpha: Option<Vec<u8>>,
    },
}

/// Reads an image. A JPG file stays as it is, so it loses no quality.
pub(crate) fn read(file: &[u8]) -> Result<PdfImage> {
    let source = Source::detect(file).ok_or(Error::Unsupported)?;
    let mut picture = source.decode(file)?;
    let (width, height) = picture.dimensions();
    let dpi = dpi(&picture);
    let (channels, data) = if source == Source::Writable(Format::Jpeg) {
        let channels = match &picture.pixels {
            Pixels::Cmyk { .. } => 4,
            Pixels::Plain(image) if image.color().has_color() => 3,
            Pixels::Plain(_) => 1,
        };
        let data = Data::Jpeg {
            file: jpeg::strip(file)?,
            inverted: jpeg::is_inverted_cmyk(file)?,
        };
        (channels, data)
    } else {
        if matches!(picture.pixels, Pixels::Cmyk { .. }) {
            picture = color::fit(picture, Format::Png)?;
        }
        picture = color::fit(picture, Format::Jpeg)?;
        let Pixels::Plain(image) = &picture.pixels else {
            return Err(Error::Unsupported);
        };
        raw(image, picture.icc.is_none())
    };
    let icc = picture.icc.filter(|icc| {
        let space = icc.get(16..20);
        space
            == Some(match channels {
                1 => b"GRAY",
                3 => b"RGB ",
                _ => b"CMYK",
            })
    });
    Ok(PdfImage {
        width,
        height,
        orientation: picture.orientation,
        dpi,
        icc,
        more_pages: picture.more_pages,
        channels,
        data,
    })
}

/// Stores an image without color as gray, if `may_be_gray`.
fn raw(image: &DynamicImage, may_be_gray: bool) -> (usize, Data) {
    let color = image.color();
    let alpha = color.has_alpha().then(|| {
        let alpha = image.to_luma_alpha8();
        alpha.pixels().map(|pixel| pixel.0[1]).collect::<Vec<u8>>()
    });
    let alpha = alpha.filter(|alpha| alpha.iter().any(|value| *value < 255));
    let (channels, samples) = match (image, color.has_color()) {
        (DynamicImage::ImageRgb8(image), _) => (3, image.as_raw().clone()),
        (_, true) => (3, image.to_rgb8().into_raw()),
        (_, false) => (1, image.to_luma8().into_raw()),
    };
    let (pixels, _) = samples.as_chunks::<3>();
    let is_gray = |[red, green, blue]: &[u8; 3]| red == green && green == blue;
    let (channels, samples) = if channels == 3 && may_be_gray && pixels.iter().all(is_gray) {
        (1, pixels.iter().map(|pixel| pixel[0]).collect())
    } else {
        (channels, samples)
    };
    (channels, Data::Raw { samples, alpha })
}

fn dpi(picture: &Picture) -> Option<(f64, f64)> {
    let density = if let Some(extras) = &picture.jpeg {
        let [unit, x_high, x_low, y_high, y_low] = extras.density?;
        let scale = match unit {
            1 => 1.0,
            2 => 2.54,
            _ => return None,
        };
        let value = |high, low| f64::from(u16::from_be_bytes([high, low])) * scale;
        (value(x_high, x_low), value(y_high, y_low))
    } else {
        let chunks = picture.png.as_ref()?;
        let (_, content) = chunks.iter().find(|(kind, _)| kind == b"pHYs")?;
        let &[a, b, c, d, e, f, g, h, 1] = content.as_slice() else {
            return None;
        };
        let value = |bytes| f64::from(u32::from_be_bytes(bytes)) * 0.0254;
        (value([a, b, c, d]), value([e, f, g, h]))
    };
    (density.0 > 0.0 && density.1 > 0.0).then_some(density)
}

/// Encodes a page as JPG or PNG. `rgba` has no transparent pixels.
///
/// The encoders of [`Format::encode`] make smaller files, but need seconds and 200 MB for one page
/// at 300 DPI.
pub(crate) fn encode_page(
    mut rgba: Vec<u8>,
    (width, height): (u32, u32),
    dpi: u16,
    format: Format,
    quality: u8,
) -> Result<Vec<u8>> {
    let (pixels, _) = rgba.as_chunks::<4>();
    let is_gray = |[red, green, blue, _]: &[u8; 4]| red == green && green == blue;
    let channels = if pixels.iter().all(is_gray) { 1 } else { 3 };
    let count = pixels.len();
    for at in 0..count {
        rgba.copy_within(at * 4..at * 4 + channels, at * channels);
    }
    rgba.truncate(count * channels);
    let samples = rgba;

    let mut file = Vec::new();
    if format == Format::Png {
        let color = if channels == 1 {
            ExtendedColorType::L8
        } else {
            ExtendedColorType::Rgb8
        };
        PngEncoder::new_with_quality(&mut file, CompressionType::Default, FilterType::Adaptive)
            .write_image(&samples, width, height, color)
            .map_err(|_| Error::Failed("PNG encoding failed".into()))?;
        let per_meter = (f64::from(dpi) / 0.0254).round() as u32;
        png::insert_density(&mut file, per_meter);
        return Ok(file);
    }
    let too_large = |_| Error::InvalidOptions("the page is too large for a JPG image".into());
    let width = u16::try_from(width).map_err(too_large)?;
    let height = u16::try_from(height).map_err(too_large)?;
    let color = if channels == 1 {
        jpeg_encoder::ColorType::Luma
    } else {
        jpeg_encoder::ColorType::Rgb
    };
    let mut encoder = jpeg_encoder::Encoder::new(&mut file, quality);
    encoder.set_density(PixelDensity::dpi(dpi));
    encoder.set_optimized_huffman_tables(true);
    encoder.set_sampling_factor(if quality >= jpeg::FULL_CHROMA_QUALITY {
        SamplingFactor::F_1_1
    } else {
        SamplingFactor::F_2_2
    });
    encoder
        .encode(&samples, width, height, color)
        .map_err(|_| Error::Failed("JPG encoding failed".into()))?;
    Ok(file)
}

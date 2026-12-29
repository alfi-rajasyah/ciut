use std::io::{BufWriter, Cursor, Write};

use image::{ColorType, DynamicImage, ImageError, codecs::jpeg::JpegDecoder};
use mozjpeg::{ColorSpace, Compress, Marker, PixelDensity, PixelDensityUnit};

use crate::{Context, Error, Mode, OutputFile, Preset, Result};

pub(super) const SIGNATURE: &[u8] = b"\xff\xd8\xff";

/// Rows between two checks for cancellation.
const ROWS_PER_STEP: usize = 64;

pub(super) fn compress(
    data: &[u8],
    mode: Mode,
    cx: &Context<'_>,
    output: &mut OutputFile,
) -> Result<()> {
    let (quality, chroma) = match mode {
        Mode::Preset(Preset::Light) => (85.0, 1),
        Mode::Preset(Preset::Balanced) => (75.0, 2),
        Mode::Preset(Preset::Max) => (55.0, 2),
        Mode::Lossless => {
            return Err(Error::InvalidOptions("JPG has no lossless mode".into()));
        }
        Mode::Target { .. } => return Err(super::no_target()),
    };
    let header = Header::read(data)?;
    if header.components == 4 {
        // The decoder converts CMYK to RGB, which no longer matches the color profile.
        return Err(Error::InvalidInput(
            "CMYK images are not supported yet".into(),
        ));
    }

    let decoder = JpegDecoder::new(Cursor::new(data)).map_err(invalid)?;
    let image = DynamicImage::from_decoder(decoder).map_err(invalid)?;
    cx.check_cancelled()?;
    cx.progress(0.3);

    let color_space = match image.color() {
        ColorType::L8 => ColorSpace::JCS_GRAYSCALE,
        ColorType::Rgb8 => ColorSpace::JCS_RGB,
        _ => return Err(Error::Unsupported),
    };
    let width = image.width() as usize;
    let mut encoder = Compress::new(color_space);
    encoder.set_size(width, image.height() as usize);
    encoder.set_quality(quality);
    encoder.set_progressive_mode();
    if color_space == ColorSpace::JCS_RGB {
        encoder.set_chroma_sampling_pixel_sizes((chroma, chroma), (chroma, chroma));
    }
    if let Some(density) = header.density {
        encoder.set_pixel_density(density);
    }

    let mut encoder = encoder.start_compress(BufWriter::new(output))?;
    for (marker, content) in header.metadata {
        encoder.write_marker(marker, content);
    }
    let row_bytes = width * usize::from(image.color().bytes_per_pixel());
    let pixels = image.as_bytes();
    let mut written = 0;
    for rows in pixels.chunks(row_bytes * ROWS_PER_STEP) {
        cx.check_cancelled()?;
        encoder.write_scanlines(rows)?;
        written += rows.len();
        cx.progress(0.3 + 0.4 * written as f32 / pixels.len() as f32);
    }
    encoder.finish()?.flush()?;
    cx.progress(1.0);
    Ok(())
}

fn invalid(error: ImageError) -> Error {
    match error {
        ImageError::Limits(_) => Error::Failed("the image is too large".into()),
        error => Error::InvalidInput(error.to_string()),
    }
}

/// The parts of a JPEG file that the decoder does not pass on.
struct Header<'a> {
    components: u8,
    density: Option<PixelDensity>,
    metadata: Vec<(Marker, &'a [u8])>,
}

impl<'a> Header<'a> {
    fn read(data: &'a [u8]) -> Result<Self> {
        let damaged = || Error::InvalidInput("the image is incomplete".into());
        let mut header = Self {
            components: 0,
            density: None,
            metadata: Vec::new(),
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
                0xe0 => header.density = density(content),
                // Positions of extra images in the original file, which are wrong afterwards.
                0xe2 if content.starts_with(b"MPF\0") => {}
                // Color transform of the original encoder.
                0xee => {}
                0xe1..=0xef => header.metadata.push((Marker::APP(kind - 0xe0), content)),
                0xfe => header.metadata.push((Marker::COM, content)),
                _ => {}
            }
        }
    }
}

fn density(jfif: &[u8]) -> Option<PixelDensity> {
    let [b'J', b'F', b'I', b'F', 0, _, _, unit, x1, x2, y1, y2, ..] = jfif else {
        return None;
    };
    Some(PixelDensity {
        unit: match unit {
            1 => PixelDensityUnit::Inches,
            2 => PixelDensityUnit::Centimeters,
            _ => PixelDensityUnit::PixelAspectRatio,
        },
        x: u16::from_be_bytes([*x1, *x2]),
        y: u16::from_be_bytes([*y1, *y2]),
    })
}

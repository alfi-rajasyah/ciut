//! Shrinks and re-encodes color and gray images. This is the only step that loses data.

use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image};
use hayro_jpeg2000::{ColorSpace as JpxColor, DecodeSettings, DecoderContext};
use jpeg_encoder::ColorType;
use mozjpeg_rs::{Encoder, Subsampling};
use qpdf::{
    QPdf, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType, QPdfStream, StreamDecodeLevel,
};
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

use super::ImageSettings;
use crate::pdf::object::{
    array, as_array, as_name, as_stream, boolean, filters, integer, last_filter_params, size,
    stream,
};

/// An image must lose at least this share of its size, or it stays as it is.
const MIN_SAVING: f64 = 0.10;
/// The same for an image that was lossless. It is often a screenshot or a drawing, where JPEG
/// leaves visible marks.
const MIN_SAVING_LOSSLESS: f64 = 0.40;
/// Do not resample for less than this ratio: it costs sharpness and saves little.
const MIN_DOWNSCALE: f64 = 1.25;
const MIN_PIXELS: usize = 64 * 64;
const MAX_PIXELS: usize = 200_000_000;
/// Marks of JPEG are most visible at the edges of a transparent image.
const MIN_MASK_QUALITY: u8 = 80;

/// An encoded image from the document, ready to be processed on another thread.
pub(super) struct Source {
    id: u32,
    data: Vec<u8>,
    codec: Codec,
    /// Size of the stream in the file.
    encoded_len: usize,
    width: usize,
    height: usize,
    /// Channels of the color space. Unknown for a JPEG 2000 image that has its own.
    channels: Option<usize>,
    palette: Option<Palette>,
    /// Width and height in points on the page.
    drawn: Option<(f64, f64)>,
    is_mask: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Codec {
    Jpeg,
    Jpeg2000,
    /// Raw samples with this many bits.
    Raw(usize),
}

struct Palette {
    channels: usize,
    colors: Vec<u8>,
}

pub(super) struct Encoded {
    id: u32,
    jpeg: Vec<u8>,
    width: usize,
    height: usize,
    channels: usize,
    new_color_space: bool,
    /// Size of the stream before.
    before: usize,
}

impl Encoded {
    pub(super) fn saved(&self) -> u64 {
        self.before.saturating_sub(self.jpeg.len()) as u64
    }
}

struct Pixels {
    width: usize,
    height: usize,
    channels: usize,
    data: Vec<u8>,
}

/// Reads an image. Returns `None` for an image that must stay as it is.
pub(super) fn read(image: &QPdfStream, drawn: Option<(f64, f64)>, is_mask: bool) -> Option<Source> {
    let dictionary = image.get_dictionary();
    let width = size(&dictionary, "/Width")?;
    let height = size(&dictionary, "/Height")?;
    if !(MIN_PIXELS..=MAX_PIXELS).contains(&width.checked_mul(height)?)
        || boolean(&dictionary, "/ImageMask")
        // A color key needs exact colors.
        || array(&dictionary, "/Mask").is_some()
        // The colors were already mixed with the mask, so both need the same pixels.
        || dictionary.has("/Matte")
        || stream(&dictionary, "/SMask").is_some_and(|mask| mask.get_dictionary().has("/Matte"))
        || integer(&dictionary, "/SMaskInData").unwrap_or(0) != 0
    {
        return None;
    }
    let bits = size(&dictionary, "/BitsPerComponent");
    let codec = match filters(&dictionary).last().map(String::as_str) {
        Some("/DCTDecode") => {
            if last_filter_params(&dictionary).is_some_and(|p| p.has("/ColorTransform")) {
                return None;
            }
            Codec::Jpeg
        }
        Some("/JPXDecode") => Codec::Jpeg2000,
        Some("/FlateDecode" | "/LZWDecode" | "/RunLengthDecode") | None => Codec::Raw(bits?),
        _ => return None,
    };
    let space = dictionary
        .get("/ColorSpace")
        .filter(|space| space.get_type() != QPdfObjectType::Null);
    let palette = space.as_ref().and_then(palette);
    let channels = match &space {
        _ if palette.is_some() => Some(1),
        Some(space) => Some(color_channels(space)?),
        None if codec == Codec::Jpeg2000 => None,
        None => return None,
    };
    match codec {
        Codec::Raw(8) => {}
        // One bit is for JBIG2.
        Codec::Raw(2 | 4) if palette.is_some() => {}
        Codec::Raw(_) => return None,
        _ if palette.is_some() => return None,
        _ => {}
    }
    if palette.is_some() && dictionary.has("/Decode") {
        return None;
    }
    let encoded_len = image.get_data(StreamDecodeLevel::None).ok()?.len();
    // This level undoes Flate and similar around the image codec, and leaves the codec.
    let data = image
        .get_data(StreamDecodeLevel::Specialized)
        .ok()?
        .to_vec();
    Some(Source {
        id: image.get_id(),
        data,
        codec,
        encoded_len,
        width,
        height,
        channels,
        palette,
        drawn,
        is_mask,
    })
}

/// Encodes the image. Returns `None` if that is not worth it.
pub(super) fn encode(source: &Source, settings: ImageSettings) -> Option<Encoded> {
    let mut pixels = decode(source)?;
    let expected = pixels
        .width
        .checked_mul(pixels.height)?
        .checked_mul(pixels.channels)?;
    if pixels.data.len() < expected {
        return None;
    }
    pixels.data.truncate(expected);

    if let Some(target) = target_size(&pixels, source.drawn, settings.dpi.into()) {
        pixels = resize(pixels, target)?;
    }
    let quality = if source.is_mask {
        settings.quality.max(MIN_MASK_QUALITY)
    } else {
        settings.quality
    };
    let jpeg = encode_jpeg(&pixels, quality)?;
    let saving = match source.codec {
        Codec::Raw(_) => MIN_SAVING_LOSSLESS,
        _ => MIN_SAVING,
    };
    if jpeg.len() as f64 > source.encoded_len as f64 * (1.0 - saving) {
        return None;
    }
    Some(Encoded {
        id: source.id,
        jpeg,
        width: pixels.width,
        height: pixels.height,
        channels: pixels.channels,
        new_color_space: source.channels.is_none() || source.palette.is_some(),
        before: source.encoded_len,
    })
}

pub(super) fn apply(pdf: &QPdf, encoded: &Encoded) {
    let Some(image) = pdf.get_object_by_id(encoded.id, 0).and_then(as_stream) else {
        return;
    };
    let dictionary = image.get_dictionary();
    dictionary.set("/Width", pdf.new_integer(encoded.width as i64));
    dictionary.set("/Height", pdf.new_integer(encoded.height as i64));
    dictionary.set("/BitsPerComponent", pdf.new_integer(8));
    if encoded.new_color_space {
        // An Indexed space keeps its base, which may have a color profile.
        let base = array(&dictionary, "/ColorSpace").and_then(|space| space.get(1));
        dictionary.set(
            "/ColorSpace",
            base.unwrap_or_else(|| {
                pdf.new_name(match encoded.channels {
                    1 => "/DeviceGray",
                    3 => "/DeviceRGB",
                    _ => "/DeviceCMYK",
                })
            }),
        );
    }
    dictionary.remove("/SMaskInData");
    image.replace_data(&encoded.jpeg, pdf.new_name("/DCTDecode"), pdf.new_null());
}

fn decode(source: &Source) -> Option<Pixels> {
    let pixels = match source.codec {
        Codec::Jpeg => decode_jpeg(&source.data)?,
        Codec::Jpeg2000 => decode_jpeg2000(&source.data)?,
        Codec::Raw(bits) => match &source.palette {
            Some(palette) => expand(source, palette, bits)?,
            None => Pixels {
                width: source.width,
                height: source.height,
                channels: source.channels?,
                data: source.data.clone(),
            },
        },
    };
    let fits = source.palette.is_some() || source.channels.is_none_or(|c| c == pixels.channels);
    (fits && pixels.width * pixels.height <= MAX_PIXELS).then_some(pixels)
}

/// Replaces the indexes of a palette image with their colors.
fn expand(source: &Source, palette: &Palette, bits: usize) -> Option<Pixels> {
    let row_bytes = (source.width * bits).div_ceil(8);
    let mask = (1u16 << bits) - 1;
    let mut data = Vec::with_capacity(source.width * source.height * palette.channels);
    for y in 0..source.height {
        let row = source.data.get(y * row_bytes..(y + 1) * row_bytes)?;
        for x in 0..source.width {
            let bit = x * bits;
            let value = u16::from(row[bit / 8]) >> (8 - bits - bit % 8) & mask;
            let start = usize::from(value) * palette.channels;
            data.extend_from_slice(palette.colors.get(start..start + palette.channels)?);
        }
    }
    Some(Pixels {
        width: source.width,
        height: source.height,
        channels: palette.channels,
        data,
    })
}

fn target_size(pixels: &Pixels, drawn: Option<(f64, f64)>, dpi: f64) -> Option<(usize, usize)> {
    let (width, height) = drawn.filter(|drawn| drawn.0 > 0.0 && drawn.1 > 0.0)?;
    let needed =
        (width / 72.0 * dpi / pixels.width as f64).max(height / 72.0 * dpi / pixels.height as f64);
    (needed * MIN_DOWNSCALE < 1.0).then(|| {
        let scale = |size: usize| ((size as f64 * needed).round() as usize).max(1);
        (scale(pixels.width), scale(pixels.height))
    })
}

fn resize(pixels: Pixels, (width, height): (usize, usize)) -> Option<Pixels> {
    let kind = match pixels.channels {
        1 => PixelType::U8,
        3 => PixelType::U8x3,
        _ => PixelType::U8x4,
    };
    let (old_width, old_height) = (pixels.width as u32, pixels.height as u32);
    let source = Image::from_vec_u8(old_width, old_height, pixels.data, kind).ok()?;
    let mut target = Image::new(width as u32, height as u32, kind);
    // The fourth channel is black ink, not transparency.
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .use_alpha(false);
    Resizer::new().resize(&source, &mut target, &options).ok()?;
    Some(Pixels {
        width,
        height,
        channels: pixels.channels,
        data: target.into_vec(),
    })
}

fn decode_jpeg(data: &[u8]) -> Option<Pixels> {
    let mut decoder = JpegDecoder::new(ZCursor::new(data));
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    if width.checked_mul(height)? > MAX_PIXELS {
        return None;
    }
    let (channels, space) = match decoder.input_colorspace()? {
        ColorSpace::Luma => (1, ColorSpace::Luma),
        ColorSpace::YCbCr | ColorSpace::RGB => (3, ColorSpace::RGB),
        // The samples stay as stored, so an inverting /Decode still applies.
        ColorSpace::CMYK | ColorSpace::YCCK => (4, ColorSpace::CMYK),
        _ => return None,
    };
    let options = DecoderOptions::default()
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX)
        .jpeg_set_out_colorspace(space);
    decoder.set_options(options);
    Some(Pixels {
        width,
        height,
        channels,
        data: decoder.decode().ok()?,
    })
}

fn decode_jpeg2000(data: &[u8]) -> Option<Pixels> {
    let image = hayro_jpeg2000::Image::new(data, &DecodeSettings::default()).ok()?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    if image.has_alpha() || width.checked_mul(height)? > MAX_PIXELS {
        return None;
    }
    let channels = match image.color_space() {
        JpxColor::Gray => 1,
        JpxColor::RGB => 3,
        other => match other.num_channels() {
            channels @ (1 | 3 | 4) => channels.into(),
            _ => return None,
        },
    };
    let mut context = DecoderContext::default();
    let data = image.decode(&mut context).ok()?.data_u8().ok()?;
    Some(Pixels {
        width,
        height,
        channels,
        data,
    })
}

fn encode_jpeg(pixels: &Pixels, quality: u8) -> Option<Vec<u8>> {
    let (width, height) = (pixels.width, pixels.height);
    if pixels.channels == 4 {
        // The other encoder has no CMYK. This one inverts the samples, as Adobe programs do, but
        // PDF readers use them as they are.
        let inverted: Vec<u8> = pixels.data.iter().map(|sample| !sample).collect();
        let mut jpeg = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, quality);
        encoder.set_progressive(true);
        encoder.set_optimized_huffman_tables(true);
        let size = (width.try_into().ok()?, height.try_into().ok()?);
        encoder
            .encode(&inverted, size.0, size.1, ColorType::CmykAsYcck)
            .ok()?;
        return Some(jpeg);
    }
    let encoder = Encoder::progressive_balanced()
        .quality(quality)
        .subsampling(Subsampling::S420);
    let size = (width.try_into().ok()?, height.try_into().ok()?);
    match pixels.channels {
        1 => encoder.encode_gray(&pixels.data, size.0, size.1),
        _ => encoder.encode_rgb(&pixels.data, size.0, size.1),
    }
    .ok()
}

/// Channels of the color spaces whose samples can go into a JPEG unchanged.
pub(super) fn color_channels(space: &QPdfObject) -> Option<usize> {
    if let Some(name) = as_name(space) {
        return match name.as_str() {
            "/DeviceGray" => Some(1),
            "/DeviceRGB" => Some(3),
            "/DeviceCMYK" => Some(4),
            _ => None,
        };
    }
    let space = as_array(space.clone())?;
    match as_name(&space.get(0)?)?.as_str() {
        "/CalGray" | "/Separation" => Some(1),
        "/CalRGB" => Some(3),
        "/ICCBased" => {
            let profile: QPdfDictionary = as_stream(space.get(1)?)?.get_dictionary();
            size(&profile, "/N").filter(|n| matches!(n, 1 | 3 | 4))
        }
        _ => None,
    }
}

fn palette(space: &QPdfObject) -> Option<Palette> {
    let space = as_array(space.clone())?;
    if as_name(&space.get(0)?)? != "/Indexed" {
        return None;
    }
    let channels = color_channels(&space.get(1)?)?;
    let table = space.get(3)?;
    let colors = if table.get_type() == QPdfObjectType::String {
        table.as_binary_string()
    } else {
        let table = as_stream(table)?;
        table
            .get_data(StreamDecodeLevel::Generalized)
            .ok()?
            .to_vec()
    };
    Some(Palette { channels, colors })
}

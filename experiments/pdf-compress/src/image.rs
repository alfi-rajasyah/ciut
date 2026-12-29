//! Decodes, shrinks, and re-encodes one image XObject.

use std::panic::catch_unwind;

use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image};
use hayro_jpeg2000::{ColorSpace as JpxColor, DecodeSettings, DecoderContext};
use mozjpeg::ColorSpaceExt;
use qpdf::{
    QPdf, QPdfArray, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType, QPdfScalar,
    QPdfStream, StreamDecodeLevel,
};

use crate::Preset;

struct Pixels {
    width: usize,
    height: usize,
    channels: usize,
    data: Vec<u8>,
}

pub enum Outcome {
    Replaced,
    Kept(&'static str),
}

/// Images are replaced only when that saves at least this share of their size.
const MIN_SAVING: f64 = 0.10;
/// Do not resample for less than this ratio: it costs sharpness and saves little.
const MIN_DOWNSCALE: f64 = 1.25;

pub fn recompress(
    pdf: &QPdf,
    stream: &QPdfStream,
    drawn: Option<(f64, f64)>,
    preset: Preset,
) -> Outcome {
    let dict = stream.get_dictionary();
    let (Some(width), Some(height)) = (integer(&dict, "/Width"), integer(&dict, "/Height")) else {
        return Outcome::Kept("no dimensions");
    };
    if width * height < 64 * 64 {
        return Outcome::Kept("small");
    }
    if dict.get("/ImageMask").is_some_and(|m| m.as_bool())
        || integer(&dict, "/BitsPerComponent") == Some(1)
    {
        return Outcome::Kept("1-bit");
    }
    if dict
        .get("/Mask")
        .is_some_and(|m| m.get_type() == QPdfObjectType::Array)
    {
        return Outcome::Kept("color key mask");
    }
    let Ok(raw) = stream.get_data(StreamDecodeLevel::None) else {
        return Outcome::Kept("unreadable");
    };
    let filter = last_filter(&dict);
    let is_jpx = filter.as_deref() == Some("/JPXDecode");
    // Without /ColorSpace, a JPX image carries its own.
    let channels = match dict
        .get("/ColorSpace")
        .filter(|c| c.get_type() != QPdfObjectType::Null)
    {
        Some(space) => match color_channels(&space) {
            Some(channels) => Some(channels),
            None => return Outcome::Kept("color space"),
        },
        None if is_jpx => None,
        None => return Outcome::Kept("no color space"),
    };

    // `Specialized` undoes Flate and similar around the image codec, and leaves the codec.
    let Ok(data) = stream.get_data(StreamDecodeLevel::Specialized) else {
        return Outcome::Kept("undecodable");
    };
    let pixels = match filter.as_deref() {
        Some("/DCTDecode") => decode_jpeg(&data),
        Some("/JPXDecode") => decode_jpx(&data),
        Some("/FlateDecode" | "/LZWDecode" | "/RunLengthDecode") | None => {
            if integer(&dict, "/BitsPerComponent") != Some(8) {
                return Outcome::Kept("bit depth");
            }
            channels.map(|channels| Pixels {
                width,
                height,
                channels,
                data: data.to_vec(),
            })
        }
        _ => return Outcome::Kept("codec"),
    };
    let Some(mut pixels) = pixels else {
        return Outcome::Kept("decode failed");
    };
    if channels.is_some_and(|c| c != pixels.channels)
        || pixels.data.len() < pixels.width * pixels.height * pixels.channels
    {
        return Outcome::Kept("mismatch");
    }
    pixels
        .data
        .truncate(pixels.width * pixels.height * pixels.channels);

    if let Some(target) = target_size(&pixels, drawn, preset.dpi) {
        let Some(smaller) = resize(&pixels, target) else {
            return Outcome::Kept("resize failed");
        };
        pixels = smaller;
    }
    let Some(jpeg) = encode_jpeg(&pixels, preset.quality) else {
        return Outcome::Kept("encode failed");
    };
    if jpeg.len() as f64 > raw.len() as f64 * (1.0 - MIN_SAVING) {
        return Outcome::Kept("not smaller");
    }

    dict.set("/Width", pdf.new_integer(pixels.width as i64));
    dict.set("/Height", pdf.new_integer(pixels.height as i64));
    dict.set("/BitsPerComponent", pdf.new_integer(8));
    if channels.is_none() {
        dict.set(
            "/ColorSpace",
            pdf.new_name(match pixels.channels {
                1 => "/DeviceGray",
                3 => "/DeviceRGB",
                _ => "/DeviceCMYK",
            }),
        );
    }
    dict.remove("/SMaskInData");
    stream.replace_data(&jpeg, pdf.new_name("/DCTDecode"), pdf.new_null());
    Outcome::Replaced
}

fn target_size(pixels: &Pixels, drawn: Option<(f64, f64)>, dpi: f64) -> Option<(usize, usize)> {
    let (width, height) = drawn.filter(|d| d.0 > 0.0 && d.1 > 0.0)?;
    let needed =
        (width / 72.0 * dpi / pixels.width as f64).max(height / 72.0 * dpi / pixels.height as f64);
    (needed * MIN_DOWNSCALE < 1.0).then(|| {
        let scale = |size: usize| ((size as f64 * needed).round() as usize).max(1);
        (scale(pixels.width), scale(pixels.height))
    })
}

fn resize(pixels: &Pixels, (width, height): (usize, usize)) -> Option<Pixels> {
    let kind = match pixels.channels {
        1 => PixelType::U8,
        3 => PixelType::U8x3,
        _ => PixelType::U8x4,
    };
    let source = Image::from_vec_u8(
        pixels.width as u32,
        pixels.height as u32,
        pixels.data.clone(),
        kind,
    )
    .ok()?;
    let mut target = Image::new(width as u32, height as u32, kind);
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

// libjpeg reports errors by unwinding, so each use needs `catch_unwind`.
fn decode_jpeg(data: &[u8]) -> Option<Pixels> {
    catch_unwind(|| {
        let decoder = mozjpeg::Decompress::new_mem(data).ok()?;
        let channels = decoder.color_space().num_components();
        let mut started = match channels {
            1 => decoder.grayscale().ok()?,
            3 => decoder.rgb().ok()?,
            // The samples stay as stored, so an inverting /Decode still applies.
            4 => decoder.to_colorspace(mozjpeg::ColorSpace::JCS_CMYK).ok()?,
            _ => return None,
        };
        let (width, height) = (started.width(), started.height());
        let data = started.read_scanlines::<u8>().ok()?;
        started.finish().ok()?;
        Some(Pixels {
            width,
            height,
            channels,
            data,
        })
    })
    .ok()
    .flatten()
}

fn decode_jpx(data: &[u8]) -> Option<Pixels> {
    let image = hayro_jpeg2000::Image::new(data, &DecodeSettings::default()).ok()?;
    let channels = match image.color_space() {
        JpxColor::Gray => 1,
        JpxColor::RGB => 3,
        other => other.num_channels() as usize,
    };
    if image.has_alpha() {
        return None;
    }
    let mut context = DecoderContext::default();
    let data = image.decode(&mut context).ok()?.data_u8().ok()?;
    Some(Pixels {
        width: image.width() as usize,
        height: image.height() as usize,
        channels,
        data,
    })
}

fn encode_jpeg(pixels: &Pixels, quality: f32) -> Option<Vec<u8>> {
    let space = match pixels.channels {
        1 => mozjpeg::ColorSpace::JCS_GRAYSCALE,
        3 => mozjpeg::ColorSpace::JCS_RGB,
        _ => mozjpeg::ColorSpace::JCS_CMYK,
    };
    catch_unwind(|| {
        let mut encoder = mozjpeg::Compress::new(space);
        encoder.set_size(pixels.width, pixels.height);
        encoder.set_quality(quality);
        encoder.set_progressive_mode();
        let mut started = encoder.start_compress(Vec::new()).ok()?;
        started.write_scanlines(&pixels.data).ok()?;
        started.finish().ok()
    })
    .ok()
    .flatten()
}

/// Channels of the color spaces whose samples can go into a JPEG unchanged.
fn color_channels(space: &QPdfObject) -> Option<usize> {
    if space.get_type() == QPdfObjectType::Name {
        return match space.as_name().as_str() {
            "/DeviceGray" => Some(1),
            "/DeviceRGB" => Some(3),
            "/DeviceCMYK" => Some(4),
            _ => None,
        };
    }
    if space.get_type() != QPdfObjectType::Array {
        return None;
    }
    let array: QPdfArray = space.clone().into();
    match array.get(0)?.as_name().as_str() {
        "/CalGray" => Some(1),
        "/CalRGB" => Some(3),
        "/ICCBased" => {
            let profile: QPdfStream = array
                .get(1)
                .filter(|p| p.get_type() == QPdfObjectType::Stream)?
                .into();
            integer(&profile.get_dictionary(), "/N").filter(|n| matches!(n, 1 | 3 | 4))
        }
        _ => None,
    }
}

pub fn last_filter(dict: &QPdfDictionary) -> Option<String> {
    let filter = dict.get("/Filter")?;
    match filter.get_type() {
        QPdfObjectType::Name => Some(filter.as_name()),
        QPdfObjectType::Array => {
            let array: QPdfArray = filter.into();
            array.iter().last().map(|f| f.as_name())
        }
        _ => None,
    }
}

pub fn integer(dict: &QPdfDictionary, key: &str) -> Option<usize> {
    let value = dict
        .get(key)
        .filter(|v| v.get_type() == QPdfObjectType::Integer)?;
    usize::try_from(QPdfScalar::from(value).as_i64()).ok()
}

//! Conversions for formats that cannot hold the colors of the original.

use std::sync::Arc;

use image::{DynamicImage, ImageBuffer};
use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, DataColorSpace, Layout, MatrixCoefficients,
    RenderingIntent, TransferCharacteristics, Transform8BitExecutor, TransformOptions,
};

use super::{
    Format,
    picture::{Picture, Pixels},
};
use crate::{Error, Result};

/// Transfer functions of ITU-T H.273 that need an HDR screen: PQ and HLG.
const HDR: [u16; 2] = [16, 18];

/// Changes the colors only if `format` cannot store them as they are.
pub(super) fn fit(mut picture: Picture, format: Format) -> Result<Picture> {
    let space = picture
        .icc
        .as_deref()
        .and_then(|icc| ColorProfile::new_from_slice(icc).ok())
        .map(|profile| (profile.color_space, profile));

    match (&picture.pixels, space) {
        (Pixels::Cmyk { .. }, _) if format == Format::Jpeg => return Ok(picture),
        (
            Pixels::Cmyk {
                width,
                height,
                data,
            },
            space,
        ) => {
            let profile = space
                .filter(|(space, _)| *space == DataColorSpace::Cmyk)
                .map(|(_, profile)| profile);
            let rgb = cmyk_to_srgb(data, profile.as_ref());
            let image = ImageBuffer::from_raw(*width, *height, rgb)
                .expect("the buffer has the size of the image");
            picture.pixels = Pixels::Plain(DynamicImage::ImageRgb8(image));
            picture.set_icc(None);
        }
        (Pixels::Plain(image), Some((DataColorSpace::Gray, profile))) => {
            let gray = !image.color().has_color();
            if gray && matches!(format, Format::WebP | Format::Avif) {
                // These formats store gray images in color, which needs a color profile.
                picture.pixels = Pixels::Plain(gray_to_srgb(image, &profile)?);
                picture.set_icc(None);
            } else if !gray {
                picture.set_icc(None);
            }
        }
        // Without a valid profile, every viewer shows the colors as sRGB.
        (Pixels::Plain(_), Some((DataColorSpace::Rgb, _))) => {}
        (Pixels::Plain(_), _) => picture.set_icc(None),
    }

    if format == Format::Avif || picture.icc.is_some() {
        return Ok(picture);
    }
    match picture.cicp.take() {
        None | Some((1 | 2, 1 | 2 | 6 | 13 | 14 | 15)) => Ok(picture),
        Some((_, transfer)) if HDR.contains(&transfer) => Err(Error::InvalidOptions(
            "an HDR image can only be saved as AVIF".into(),
        )),
        Some(cicp) => {
            picture.set_icc(profile_of(cicp));
            Ok(picture)
        }
    }
}

fn profile_of((primaries, transfer): (u16, u16)) -> Option<Vec<u8>> {
    let profile = ColorProfile::new_from_cicp(CicpProfile {
        color_primaries: CicpColorPrimaries::try_from(primaries as u8).ok()?,
        transfer_characteristics: TransferCharacteristics::try_from(transfer as u8).ok()?,
        matrix_coefficients: MatrixCoefficients::Identity,
        full_range: true,
    });
    profile.encode().ok()
}

fn options() -> TransformOptions {
    TransformOptions {
        rendering_intent: RenderingIntent::RelativeColorimetric,
        ..TransformOptions::default()
    }
}

/// CMYK has four samples, as RGBA. A small profile may have only the perceptual table.
fn from_cmyk(profile: &ColorProfile) -> Option<Arc<Transform8BitExecutor>> {
    let intents = [
        RenderingIntent::RelativeColorimetric,
        RenderingIntent::Perceptual,
    ];
    intents.into_iter().find_map(|rendering_intent| {
        let options = TransformOptions {
            rendering_intent,
            ..TransformOptions::default()
        };
        let srgb = ColorProfile::new_srgb();
        profile
            .create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgb, options)
            .ok()
    })
}

fn cmyk_to_srgb(data: &[u8], profile: Option<&ColorProfile>) -> Vec<u8> {
    let mut rgb = vec![0; data.len() / 4 * 3];
    let converted = profile
        .and_then(from_cmyk)
        .is_some_and(|transform| transform.transform(data, &mut rgb).is_ok());
    if !converted {
        let (inks, _) = data.as_chunks::<4>();
        let (pixels, _) = rgb.as_chunks_mut::<3>();
        for (pixel, [cyan, magenta, yellow, black]) in pixels.iter_mut().zip(inks) {
            *pixel = [cyan, magenta, yellow].map(|ink| {
                let light = u16::from(255 - ink) * u16::from(255 - black);
                ((light + 127) / 255) as u8
            });
        }
    }
    rgb
}

fn gray_to_srgb(image: &DynamicImage, profile: &ColorProfile) -> Result<DynamicImage> {
    let failed = |_| Error::Failed("the color conversion failed".into());
    let srgb = ColorProfile::new_srgb();
    let (width, height) = (image.width(), image.height());
    if image.color().has_alpha() {
        let gray = image.to_luma_alpha8();
        let mut rgba = vec![0; gray.len() * 2];
        profile
            .create_transform_8bit(Layout::GrayAlpha, &srgb, Layout::Rgba, options())
            .and_then(|transform| transform.transform(&gray, &mut rgba))
            .map_err(failed)?;
        Ok(ImageBuffer::from_raw(width, height, rgba)
            .map(DynamicImage::ImageRgba8)
            .expect("the buffer has the size of the image"))
    } else {
        let gray = image.to_luma8();
        let mut rgb = vec![0; gray.len() * 3];
        profile
            .create_transform_8bit(Layout::Gray, &srgb, Layout::Rgb, options())
            .and_then(|transform| transform.transform(&gray, &mut rgb))
            .map_err(failed)?;
        Ok(ImageBuffer::from_raw(width, height, rgb)
            .map(DynamicImage::ImageRgb8)
            .expect("the buffer has the size of the image"))
    }
}

/// Puts the image on a white background, for formats without transparency.
pub(super) fn on_white(image: &DynamicImage) -> DynamicImage {
    let pixels = image.to_rgba8();
    let flat =
        image::RgbImage::from_fn(image.width(), image.height(), |x, y| {
            let [red, green, blue, alpha] = pixels.get_pixel(x, y).0;
            let alpha = u16::from(alpha);
            image::Rgb([red, green, blue].map(|sample| {
                ((u16::from(sample) * alpha + 255 * (255 - alpha) + 127) / 255) as u8
            }))
        });
    DynamicImage::ImageRgb8(flat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_cmyk_like_little_cms() {
        let file = include_bytes!("../../../../corpus/images/cmyk-profile.jpg");
        let picture = Format::Jpeg.decode(file).unwrap();
        let profile = ColorProfile::new_from_slice(&picture.icc.unwrap()).unwrap();
        for (ink, expected) in [
            ([0, 0, 0, 0], [255, 254, 255]),
            ([255, 0, 0, 0], [0, 173, 239]),
            ([0, 255, 0, 0], [236, 0, 139]),
            ([0, 0, 0, 255], [34, 31, 32]),
            ([128, 64, 32, 20], [120, 155, 183]),
        ] {
            let result = cmyk_to_srgb(&ink, Some(&profile));
            let close = result.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2);
            assert!(close, "{ink:?}: {result:?}");
        }
        assert_eq!(cmyk_to_srgb(&[0, 255, 0, 0], None), [255, 0, 255]);
    }

    #[test]
    fn makes_a_profile_from_color_numbers() {
        let picture = |cicp| Picture {
            cicp: Some(cicp),
            ..Picture::new(DynamicImage::new_rgb8(1, 1))
        };
        let icc = |cicp, format| fit(picture(cicp), format).unwrap().icc;
        assert!(icc((1, 13), Format::Jpeg).is_none());
        // Display P3 with the curve of sRGB.
        assert!(icc((12, 13), Format::Avif).is_none());
        let profile = ColorProfile::new_from_slice(&icc((12, 13), Format::Png).unwrap()).unwrap();
        let mut srgb = [0; 3];
        profile
            .create_transform_8bit(
                Layout::Rgb,
                &ColorProfile::new_srgb(),
                Layout::Rgb,
                options(),
            )
            .unwrap()
            .transform(&[200, 100, 50], &mut srgb)
            .unwrap();
        // Calculated with the matrix in CSS Color 4.
        let expected = [215, 93, 31];
        let close = srgb.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2);
        assert!(close, "{srgb:?}");
        assert!(fit(picture((9, 16)), Format::WebP).is_err());
    }
}

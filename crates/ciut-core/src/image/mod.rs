//! Image engine.

mod avif;
mod jpeg;
mod picture;
mod png;
mod step;
mod target;
mod webp;

use std::{fs, io::Write, path::Path};

use picture::Picture;

use crate::{Context, Error, Mode, OutputFile, Preset, Result, Task};

/// Compresses one image and keeps its format, metadata, and color profile.
#[derive(Clone, Copy, Debug, Default)]
pub struct Compress {
    pub mode: Mode,
}

impl Task for Compress {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let data = fs::read(input)?;
        let format = Format::detect(&data).ok_or(Error::Unsupported)?;
        let mut file = cx.create("compressed", format.keep_extension(input))?;
        cx.progress(0.1);

        let mode = self.mode;
        let result = match mode {
            Mode::Target {
                bytes,
                keep_smallest,
            } => target::compress(cx, data, format, bytes, keep_smallest)?,
            _ if format == Format::Png => step::run(cx, move || compress_png(&data, mode))?,
            _ => {
                let picture = step::run(cx, move || format.decode(&data))?;
                cx.progress(0.3);
                let quality = format.quality(mode, &picture);
                step::run(cx, move || format.encode(&picture, quality))?
            }
        };
        cx.progress(0.9);
        file.write_all(&result)?;
        Ok(vec![file])
    }
}

fn compress_png(data: &[u8], mode: Mode) -> Result<Vec<u8>> {
    let (effort, may_lose_colors) = match mode {
        Mode::Preset(Preset::Light) => (png::Effort::Low, false),
        Mode::Preset(Preset::Max) => (png::Effort::High, true),
        Mode::Preset(Preset::Balanced) => (png::Effort::Medium, true),
        Mode::Lossless | Mode::Target { .. } => (png::Effort::Medium, false),
    };
    let lossless = png::optimize(data, effort)?;
    if !may_lose_colors || png::is_animated(data) || png::has_palette(data) {
        return Ok(lossless);
    }
    let picture = png::decode(data)?;
    if mode != Mode::Preset(Preset::Max) && !png::fits_palette(&picture) {
        return Ok(lossless);
    }
    let palette = png::encode(&picture, Quality::Lossy(100))?;
    Ok(if palette.len() < lossless.len() {
        palette
    } else {
        lossless
    })
}

/// An image format that Ciut can write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    WebP,
    Avif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quality {
    Lossless,
    /// From 1 to 100. The same number means something else in each format.
    Lossy(u8),
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Jpeg, Self::Png, Self::WebP, Self::Avif];

    /// Guesses the format from the file extension.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        Self::ALL
            .into_iter()
            .find(|format| format.fits_extension(extension))
    }

    /// The content decides, because the extension can be wrong.
    fn detect(data: &[u8]) -> Option<Self> {
        if data.starts_with(jpeg::SIGNATURE) {
            Some(Self::Jpeg)
        } else if data.starts_with(png::SIGNATURE) {
            Some(Self::Png)
        } else if webp::is_webp(data) {
            Some(Self::WebP)
        } else if avif::is_avif(data) {
            Some(Self::Avif)
        } else {
            None
        }
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Jpeg => &["jpg", "jpeg"],
            Self::Png => &["png"],
            Self::WebP => &["webp"],
            Self::Avif => &["avif"],
        }
    }

    fn fits_extension(self, extension: &str) -> bool {
        self.extensions()
            .iter()
            .any(|fitting| fitting.eq_ignore_ascii_case(extension))
    }

    /// The extension of the input if it fits the format, such as `JPG`, or else the usual one.
    fn keep_extension(self, input: &Path) -> &str {
        input
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|current| self.fits_extension(current))
            .unwrap_or(self.extensions()[0])
    }

    fn decode(self, data: &[u8]) -> Result<Picture> {
        match self {
            Self::Jpeg => jpeg::decode(data),
            Self::Png => png::decode(data),
            Self::WebP => webp::decode(data),
            Self::Avif => avif::decode(data),
        }
    }

    fn encode(self, picture: &Picture, quality: Quality) -> Result<Vec<u8>> {
        match self {
            Self::Jpeg => jpeg::encode(picture, quality),
            Self::Png => png::encode(picture, quality),
            Self::WebP => webp::encode(picture, quality),
            Self::Avif => avif::encode(picture, quality),
        }
    }

    fn quality(self, mode: Mode, picture: &Picture) -> Quality {
        let preset = match mode {
            Mode::Preset(Preset::Light) if picture.from_lossless => return Quality::Lossless,
            Mode::Preset(preset) => preset,
            Mode::Lossless | Mode::Target { .. } => return Quality::Lossless,
        };
        // Chosen with test photos so that a preset looks the same in every format.
        let [light, balanced, max] = match self {
            Self::Jpeg => [85, 75, 55],
            Self::WebP => [87, 78, 60],
            Self::Avif => [84, 72, 54],
            Self::Png => return Quality::Lossless,
        };
        Quality::Lossy(match preset {
            Preset::Light => light,
            Preset::Balanced => balanced,
            Preset::Max => max,
        })
    }

    /// The qualities to try for a target size. Below the first one, the damage is obvious.
    fn quality_range(self) -> (u8, u8) {
        match self {
            Self::Jpeg => (30, 95),
            Self::Png => (30, 100),
            Self::WebP => (25, 95),
            Self::Avif => (30, 95),
        }
    }
}

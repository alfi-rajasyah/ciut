//! Image engine.

mod avif;
mod color;
mod edit;
mod exif;
mod input;
pub(crate) mod jpeg;
pub(crate) mod pdf;
mod picture;
mod png;
mod step;
mod strip;
mod target;
mod webp;

use std::{fs, io::Write, path::Path, str::FromStr, sync::Arc};

pub use edit::{Crop, Edit, Resize, Rotate};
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

        let result = if format == Format::Png {
            compress_png(cx, data, self.mode)?
        } else if matches!(self.mode, Mode::Target { bytes, .. } if data.len() as u64 <= bytes) {
            // The queue sees that this is not smaller and keeps the original.
            data
        } else {
            let picture = step::run(cx, move || format.decode(&data))?;
            cx.progress(0.3);
            format.save(cx, Arc::new(picture), self.mode)?
        };
        cx.progress(0.9);
        file.write_all(&result)?;
        Ok(vec![file])
    }
}

/// Starts from the file and not from its pixels, to keep every chunk and an animation.
fn compress_png(cx: &Context<'_>, data: Vec<u8>, mode: Mode) -> Result<Vec<u8>> {
    let effort = match mode {
        Mode::Preset(Preset::Light) => png::Effort::Low,
        Mode::Preset(Preset::Max) => png::Effort::High,
        _ => png::Effort::Medium,
    };
    let few_colors = png::has_palette(&data);
    let animated = png::is_animated(&data);
    let data = Arc::new(data);
    let file = Arc::clone(&data);
    let lossless = step::run(cx, move || png::optimize(&file, effort))?;
    let enough = match mode {
        Mode::Preset(Preset::Light) | Mode::Lossless => true,
        Mode::Preset(_) => few_colors || animated,
        Mode::Target { bytes, .. } => lossless.len() as u64 <= bytes,
    };
    if enough {
        return Ok(lossless);
    }
    if let (Mode::Target { keep_smallest, .. }, true) = (mode, animated) {
        // Decoding would keep only the first frame.
        return target::smallest_or_error(cx, lossless, keep_smallest);
    }
    let picture = Arc::new(step::run(cx, move || png::decode(&data))?);
    cx.progress(0.4);
    Format::Png.save_better(cx, picture, mode, lossless)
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
        Self::from_extension(extension_of(path))
    }

    fn from_extension(extension: &str) -> Option<Self> {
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

    /// Such as `jpg`, for file names and options.
    pub fn extension(self) -> &'static str {
        self.extensions()[0]
    }

    fn fits_extension(self, extension: &str) -> bool {
        self.extensions()
            .iter()
            .any(|fitting| fitting.eq_ignore_ascii_case(extension))
    }

    /// The extension of the input if it fits the format, such as `JPG`, or else the usual one.
    fn keep_extension(self, input: &Path) -> &str {
        let current = extension_of(input);
        if self.fits_extension(current) {
            current
        } else {
            self.extension()
        }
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

    fn is_lossless_possible(self) -> bool {
        matches!(self, Self::Png | Self::WebP)
    }

    /// Encodes the picture as `mode` says. Can be cancelled at any time.
    fn save(self, cx: &Context<'_>, picture: Arc<Picture>, mode: Mode) -> Result<Vec<u8>> {
        let lossless = match mode {
            Mode::Lossless => true,
            Mode::Preset(preset) => {
                self == Self::Png
                    || (preset == Preset::Light
                        && picture.from_lossless
                        && self.is_lossless_possible())
            }
            Mode::Target { .. } => {
                self == Self::Png || (picture.from_lossless && self.is_lossless_possible())
            }
        };
        if !lossless {
            return match mode {
                Mode::Target {
                    bytes,
                    keep_smallest,
                } => target::search(cx, picture, self, bytes, keep_smallest, None),
                Mode::Preset(preset) => {
                    let quality = self.quality(preset);
                    step::run(cx, move || self.encode(&picture, quality))
                }
                Mode::Lossless => unreachable!("handled above"),
            };
        }
        let source = Arc::clone(&picture);
        let result = step::run(cx, move || self.encode(&source, Quality::Lossless))?;
        self.save_better(cx, picture, mode, result)
    }

    /// Looks for a smaller result than `lossless` if `mode` allows it.
    fn save_better(
        self,
        cx: &Context<'_>,
        picture: Arc<Picture>,
        mode: Mode,
        lossless: Vec<u8>,
    ) -> Result<Vec<u8>> {
        let always = match mode {
            Mode::Lossless | Mode::Preset(Preset::Light) => return Ok(lossless),
            Mode::Target {
                bytes,
                keep_smallest,
            } => {
                if lossless.len() as u64 <= bytes {
                    return Ok(lossless);
                }
                return target::search(cx, picture, self, bytes, keep_smallest, Some(lossless));
            }
            Mode::Preset(preset) => preset == Preset::Max,
        };
        step::run(cx, move || {
            if !always && !png::fits_palette(&picture) {
                return Ok(lossless);
            }
            let palette = self.encode(&picture, Quality::Lossy(100))?;
            Ok(if palette.len() < lossless.len() {
                palette
            } else {
                lossless
            })
        })
    }

    fn quality(self, preset: Preset) -> Quality {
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

impl FromStr for Format {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::from_extension(text).ok_or("expected jpg, png, webp, or avif")
    }
}

/// An image format that Ciut can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Writable(Format),
    Bmp,
    Tiff,
}

impl Source {
    fn detect(data: &[u8]) -> Option<Self> {
        if let Some(format) = Format::detect(data) {
            Some(Self::Writable(format))
        } else if input::is_bmp(data) {
            Some(Self::Bmp)
        } else if input::is_tiff(data) {
            Some(Self::Tiff)
        } else {
            None
        }
    }

    fn default_output(self) -> Format {
        match self {
            Self::Writable(format) => format,
            Self::Bmp | Self::Tiff => Format::Png,
        }
    }

    fn decode(self, data: &[u8]) -> Result<Picture> {
        match self {
            Self::Writable(Format::Png) if png::is_animated(data) => Err(Error::InvalidOptions(
                "animated images are not supported yet".into(),
            )),
            Self::Writable(format) => format.decode(data),
            Self::Bmp => input::decode_bmp(data),
            Self::Tiff => input::decode_tiff(data),
        }
    }
}

fn extension_of(path: &Path) -> &str {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
}

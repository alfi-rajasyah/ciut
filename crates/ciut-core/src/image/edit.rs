use std::{fs, io::Write, path::PathBuf, str::FromStr, sync::Arc};

use fast_image_resize::{ResizeOptions, Resizer};
use image::{DynamicImage, ImageBuffer, metadata::Orientation};

use super::{
    Format, Source, color, extension_of, input,
    picture::{MAX_DECODED_BYTES, Picture, Pixels},
    step, strip,
};
use crate::{Context, Destination, Error, Job, Mode, OutputFile, Preset, Result, Task};

/// Changes one image. The steps run in the order of the fields.
///
/// It reads JPG, PNG, WebP, AVIF, BMP, and TIFF. The picture is turned upright first, so
/// `rotate` and `crop` work on what the user sees.
#[derive(Clone, Copy, Debug)]
pub struct Edit {
    pub rotate: Option<Rotate>,
    pub crop: Option<Crop>,
    pub resize: Option<Resize>,
    /// Removes EXIF (with GPS), XMP, and comments, but not the color profile. Without another
    /// step, the pixels do not change.
    pub strip_metadata: bool,
    /// The type of the result. By default the type of the input, or PNG for BMP and TIFF.
    pub format: Option<Format>,
    /// How to save the changed pixels. The default is [`Preset::Light`].
    pub mode: Mode,
}

impl Default for Edit {
    fn default() -> Self {
        Self {
            rotate: None,
            crop: None,
            resize: None,
            strip_metadata: false,
            format: None,
            mode: Mode::Preset(Preset::Light),
        }
    }
}

impl Edit {
    /// Fails at once with [`Error::Unsupported`] if the extension is not one of an image that
    /// Ciut can read.
    pub fn job(self, input: PathBuf, destination: Destination) -> Result<Job> {
        let extension = extension_of(&input);
        let readable = Format::from_path(&input).is_some()
            || input::EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension));
        if !readable {
            return Err(Error::Unsupported);
        }
        Ok(Job::new(self, vec![input], destination))
    }

    fn changes_pixels(&self) -> bool {
        self.rotate.is_some() || self.crop.is_some() || self.resize.is_some()
    }

    /// The end of the file name.
    fn suffix(&self, converts: bool) -> &'static str {
        let names = [
            self.rotate.map(|_| "rotated"),
            self.crop.map(|_| "cropped"),
            self.resize.map(|_| "resized"),
            self.strip_metadata.then_some("no-metadata"),
        ];
        let mut names = names.into_iter().flatten();
        match (names.next(), names.next()) {
            // The new extension is enough.
            (None, _) if converts => "",
            (None, _) => "converted",
            (Some(name), None) => name,
            (Some(_), Some(_)) => "edited",
        }
    }
}

impl Task for Edit {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let data = fs::read(input)?;
        let source = Source::detect(&data).ok_or(Error::Unsupported)?;
        let format = self.format.unwrap_or(source.default_output());
        let converts = source != Source::Writable(format);
        let extension = if converts {
            format.extension()
        } else {
            format.keep_extension(input)
        };
        let mut file = cx.create(self.suffix(converts), extension)?;
        cx.progress(0.1);

        let result = if self.strip_metadata && !self.changes_pixels() && !converts {
            step::run(cx, move || strip::strip(&data, format))?
        } else {
            let edit = *self;
            let picture = step::run(cx, move || {
                let picture = color::fit(source.decode(&data)?, format)?;
                edit.apply(picture)
            })?;
            if picture.more_pages {
                cx.warn("only the first page was used");
            }
            cx.progress(0.4);
            format.save(cx, Arc::new(picture), self.mode)?
        };
        cx.progress(0.9);
        file.write_all(&result)?;
        Ok(vec![file])
    }
}

impl Edit {
    fn apply(&self, mut picture: Picture) -> Result<Picture> {
        let (width, height) = picture.dimensions();
        let turned = swaps_sides(picture.orientation) != self.rotate.is_some_and(Rotate::swaps);
        let mut size = if turned {
            (height, width)
        } else {
            (width, height)
        };
        // Check the options before the slow part.
        let area = self.crop.map(|crop| crop.area(size)).transpose()?;
        if let Some([.., width, height]) = area {
            size = (width, height);
        }
        let new_size = self.resize.map(|resize| resize.size(size)).transpose()?;

        let is_cmyk = matches!(picture.pixels, Pixels::Cmyk { .. });
        let mut image = match picture.pixels {
            Pixels::Plain(image) => image,
            // Four samples for each pixel, as RGBA.
            Pixels::Cmyk {
                width,
                height,
                data,
            } => ImageBuffer::from_raw(width, height, data)
                .map(DynamicImage::ImageRgba8)
                .expect("the buffer has the size of the image"),
        };
        image.apply_orientation(picture.orientation);
        if let Some(rotate) = self.rotate {
            image.apply_orientation(rotate.orientation());
        }
        if let Some([x, y, width, height]) = area {
            image = image.crop_imm(x, y, width, height);
        }
        if let Some((width, height)) = new_size
            && (width, height) != (image.width(), image.height())
        {
            image = resized(&image, (width, height), !is_cmyk)?;
        }
        picture.pixels = if is_cmyk {
            Pixels::Cmyk {
                width: image.width(),
                height: image.height(),
                data: image.into_bytes(),
            }
        } else {
            Pixels::Plain(image)
        };

        picture.metadata_after_edit(self.crop.is_some());
        if self.strip_metadata {
            picture.strip();
        }
        Ok(picture)
    }
}

fn swaps_sides(orientation: Orientation) -> bool {
    // Values 5 to 8 of EXIF.
    orientation.to_exif() > 4
}

fn resized(image: &DynamicImage, (width, height): (u32, u32), alpha: bool) -> Result<DynamicImage> {
    let bytes = u64::from(width) * u64::from(height) * u64::from(image.color().bytes_per_pixel());
    if bytes > MAX_DECODED_BYTES as u64 {
        return Err(Error::InvalidOptions("the new size is too large".into()));
    }
    let mut result = DynamicImage::new(width, height, image.color());
    let options = ResizeOptions::new().use_alpha(alpha);
    Resizer::new()
        .resize(image, &mut result, &options)
        .map_err(|_| Error::Failed("the image cannot be resized".into()))?;
    Ok(result)
}

/// A clockwise rotation. Parses from `90`, `180`, `270`, and `-90`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotate {
    Right,
    Half,
    Left,
}

impl Rotate {
    fn orientation(self) -> Orientation {
        match self {
            Self::Right => Orientation::Rotate90,
            Self::Half => Orientation::Rotate180,
            Self::Left => Orientation::Rotate270,
        }
    }

    fn swaps(self) -> bool {
        self != Self::Half
    }
}

impl FromStr for Rotate {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "90" => Ok(Self::Right),
            "180" | "-180" => Ok(Self::Half),
            "270" | "-90" => Ok(Self::Left),
            _ => Err("expected 90, 180, or 270"),
        }
    }
}

/// The part of the image to keep. Parses from `16:9`, `800x600`, and `800x600+20+10`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crop {
    /// The largest centered part with this ratio of width to height.
    Ratio(u32, u32),
    /// A centered part of this width and height, in pixels.
    Size(u32, u32),
    /// A part that starts `x` pixels from the left and `y` pixels from the top.
    Area {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
}

impl Crop {
    /// Left, top, width, and height of the part.
    fn area(self, (width, height): (u32, u32)) -> Result<[u32; 4]> {
        let centered = |w: u32, h: u32| [width.abs_diff(w) / 2, height.abs_diff(h) / 2, w, h];
        let [x, y, w, h] = match self {
            Self::Ratio(across, down) => {
                if across == 0 || down == 0 {
                    return Err(Error::InvalidOptions("a ratio cannot have a 0".into()));
                }
                let scale = |side: u32, by: u32, of: u32| {
                    let scaled = u64::from(side) * u64::from(by) / u64::from(of);
                    scaled.max(1).min(u64::from(u32::MAX)) as u32
                };
                let fitting = scale(height, across, down);
                if fitting <= width {
                    centered(fitting, height)
                } else {
                    centered(width, scale(width, down, across).min(height))
                }
            }
            Self::Size(w, h) => centered(w, h),
            Self::Area {
                x,
                y,
                width,
                height,
            } => [x, y, width, height],
        };
        let fits = |start: u32, length: u32, side: u32| {
            length > 0 && start.checked_add(length).is_some_and(|end| end <= side)
        };
        if w > width || h > height || !fits(x, w, width) || !fits(y, h, height) {
            return Err(Error::InvalidOptions(format!(
                "the part to keep must be inside the image, which has {width}x{height} pixels"
            )));
        }
        Ok([x, y, w, h])
    }
}

impl FromStr for Crop {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            if let Some((across, down)) = text.split_once(':') {
                return Some(Self::Ratio(positive(across)?, positive(down)?));
            }
            let mut parts = text.split('+');
            let (width, height) = parts.next()?.split_once('x')?;
            let (width, height) = (positive(width)?, positive(height)?);
            match (parts.next(), parts.next(), parts.next()) {
                (None, ..) => Some(Self::Size(width, height)),
                (Some(x), Some(y), None) => Some(Self::Area {
                    x: x.parse().ok()?,
                    y: y.parse().ok()?,
                    width,
                    height,
                }),
                _ => None,
            }
        };
        parse().ok_or("expected a ratio such as 16:9, or a size such as 800x600 or 800x600+20+10")
    }
}

/// The new size. Parses from `50%`, `1920`, `800x`, `x600`, and `800x600`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Resize {
    /// 100 is the original size.
    Percent(f32),
    /// Pixels of the longer side. A smaller image keeps its size.
    LongestSide(u32),
    /// The height follows from the ratio of the image.
    Width(u32),
    /// The width follows from the ratio of the image.
    Height(u32),
    /// Exactly this width and height, even if the picture gets distorted.
    Exact(u32, u32),
}

impl Resize {
    fn size(self, (width, height): (u32, u32)) -> Result<(u32, u32)> {
        let scaled = |factor: f64| {
            let side = |side: u32| (f64::from(side) * factor).round().max(1.0) as u32;
            (side(width), side(height))
        };
        let (new_width, new_height) = match self {
            Self::Percent(percent) if percent.is_finite() && percent > 0.0 => {
                scaled(f64::from(percent) / 100.0)
            }
            Self::Percent(_) => (0, 0),
            Self::LongestSide(0) => (0, 0),
            Self::LongestSide(side) => {
                scaled((f64::from(side) / f64::from(width.max(height))).min(1.0))
            }
            Self::Width(new) => (new, scaled(f64::from(new) / f64::from(width)).1),
            Self::Height(new) => (scaled(f64::from(new) / f64::from(height)).0, new),
            Self::Exact(width, height) => (width, height),
        };
        if new_width == 0 || new_height == 0 {
            return Err(Error::InvalidOptions("the new size cannot be 0".into()));
        }
        Ok((new_width, new_height))
    }
}

impl FromStr for Resize {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            if let Some(percent) = text.strip_suffix('%') {
                let percent: f32 = percent.parse().ok()?;
                return (percent.is_finite() && percent > 0.0).then_some(Self::Percent(percent));
            }
            Some(match text.split_once('x') {
                None => Self::LongestSide(positive(text)?),
                Some((width, "")) => Self::Width(positive(width)?),
                Some(("", height)) => Self::Height(positive(height)?),
                Some((width, height)) => Self::Exact(positive(width)?, positive(height)?),
            })
        };
        parse().ok_or("expected 50%, 1920 (longest side), 800x, x600, or 800x600")
    }
}

fn positive(text: &str) -> Option<u32> {
    text.parse().ok().filter(|number| *number > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_applies_sizes() {
        for (text, expected) in [
            ("50%", (400, 300)),
            ("12.5%", (100, 75)),
            ("200", (200, 150)),
            ("9000", (800, 600)),
            ("400x", (400, 300)),
            ("x1200", (1600, 1200)),
            ("10x20", (10, 20)),
        ] {
            let resize: Resize = text.parse().unwrap();
            assert_eq!(resize.size((800, 600)).unwrap(), expected, "{text}");
        }
        assert_eq!(Resize::LongestSide(10).size((1000, 1)).unwrap(), (10, 1));
        for text in ["", "x", "0", "0%", "-5%", "nan%", "0x5", "ax5", "5x5x5"] {
            assert!(text.parse::<Resize>().is_err(), "{text}");
        }
    }

    #[test]
    fn parses_and_applies_crops() {
        for (text, expected) in [
            ("1:1", [100, 0, 600, 600]),
            ("4:3", [0, 0, 800, 600]),
            ("16:9", [0, 75, 800, 450]),
            ("400x200", [200, 200, 400, 200]),
            ("10x20+790+580", [790, 580, 10, 20]),
        ] {
            let crop: Crop = text.parse().unwrap();
            assert_eq!(crop.area((800, 600)).unwrap(), expected, "{text}");
        }
        for text in ["801x5", "10x20+791+0", "10x20+0+581", "5x5+4294967295+0"] {
            let crop: Crop = text.parse().unwrap();
            assert!(crop.area((800, 600)).is_err(), "{text}");
        }
        for text in ["", "1:", "0:1", "5", "5x", "5x5+1", "5x5+1+1+1", "5x5-1-1"] {
            assert!(text.parse::<Crop>().is_err(), "{text}");
        }
    }
}

use std::{ffi::OsStr, fs, path::PathBuf};

use image::metadata::Orientation as Turn;
use qpdf::{QPdf, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfStream};

use super::{
    compress::flate::{Packed, Rows, pack},
    document::{error, verify, write, writer},
    parallel,
};
use crate::{
    Context, Destination, Error, Job, OutputFile, Result, Task,
    image::pdf::{Data, PdfImage, read},
};

const POINTS_PER_MM: f64 = 72.0 / 25.4;
/// Limit of many PDF viewers.
const MAX_SIDE: f64 = 14_400.0;
/// For images that do not know their size, or only say 72 or 96 DPI without a reason.
const DEFAULT_DPI: f64 = 150.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paper {
    /// Each page is as large as its image.
    Image,
    A3,
    #[default]
    A4,
    A5,
    Letter,
    Legal,
}

impl Paper {
    /// Width and height in points, upright.
    fn size(self) -> Option<(f64, f64)> {
        let mm = |width: f64, height: f64| (width * POINTS_PER_MM, height * POINTS_PER_MM);
        Some(match self {
            Self::Image => return None,
            Self::A3 => mm(297.0, 420.0),
            Self::A4 => mm(210.0, 297.0),
            Self::A5 => mm(148.0, 210.0),
            Self::Letter => (612.0, 792.0),
            Self::Legal => (612.0, 1008.0),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    /// Fits each image.
    #[default]
    Auto,
    Portrait,
    Landscape,
}

/// Makes a PDF with one image on each page. JPG images keep their quality and size.
#[derive(Clone, Copy, Debug, Default)]
pub struct FromImages {
    pub paper: Paper,
    /// Does nothing with [`Paper::Image`].
    pub orientation: Orientation,
    /// On each side, in millimeters.
    pub margin: f64,
}

impl FromImages {
    pub fn job(self, inputs: Vec<PathBuf>, destination: Destination) -> Job {
        Job::new(self, inputs, destination)
    }

    /// The size of the page, and the place and size of an image that is `width` × `height`
    /// points large.
    fn layout(&self, width: f64, height: f64) -> Result<Layout> {
        let margin = self.margin * POINTS_PER_MM;
        let page = match self.paper.size() {
            None => {
                let largest = MAX_SIDE - 2.0 * margin;
                let scale = (largest / width.max(height)).min(1.0);
                (width * scale + 2.0 * margin, height * scale + 2.0 * margin)
            }
            Some((short, long)) => {
                let landscape = match self.orientation {
                    Orientation::Auto => width > height,
                    Orientation::Portrait => false,
                    Orientation::Landscape => true,
                };
                if landscape {
                    (long, short)
                } else {
                    (short, long)
                }
            }
        };
        let room = (page.0 - 2.0 * margin, page.1 - 2.0 * margin);
        if !(margin >= 0.0 && room.0 >= 1.0 && room.1 >= 1.0) {
            return Err(Error::InvalidOptions("the margin does not fit".into()));
        }
        let scale = (room.0 / width).min(room.1 / height);
        let size = (width * scale, height * scale);
        Ok(Layout {
            page,
            at: ((page.0 - size.0) / 2.0, (page.1 - size.1) / 2.0),
            size,
        })
    }
}

struct Layout {
    page: (f64, f64),
    at: (f64, f64),
    size: (f64, f64),
}

impl Task for FromImages {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let first = cx.inputs().first();
        let first = first.ok_or_else(|| Error::InvalidOptions("choose an image".into()))?;
        let name = first.file_stem().and_then(OsStr::to_str);
        let output = cx.create_named(name.unwrap_or("images"), "pdf")?;

        // Each decoded photo needs much memory, so only two at a time.
        let images = parallel::run(cx, cx.inputs().len(), 2, |index| {
            Ok(Ready::new(read(&fs::read(&cx.inputs()[index])?)?))
        })?;
        if images.iter().any(|image| image.source.more_pages) {
            cx.warn("Only the first image of a file with several images is in the PDF.");
        }
        let pdf = QPdf::empty();
        for image in &images {
            cx.check_cancelled()?;
            self.add_page(&pdf, image)?;
        }
        let output = write(cx, &writer(&pdf), output)?;
        verify(cx, &output, None, images.len(), || true)?;
        Ok(vec![output])
    }
}

/// An image with its data packed for the PDF.
struct Ready {
    source: PdfImage,
    pixels: Option<(Packed, Kind)>,
    alpha: Option<Packed>,
}

#[derive(Clone, Copy)]
enum Kind {
    Bits,
    Bytes,
}

impl Ready {
    fn new(mut source: PdfImage) -> Self {
        let width = source.width as usize;
        let rows = |channels| Some(Rows { width, channels });
        let mut result = (None, None);
        if let Data::Raw { samples, alpha } = &mut source.data {
            let black_and_white =
                source.channels == 1 && samples.iter().all(|value| matches!(value, 0 | 255));
            let packed = if black_and_white {
                (pack(&bits(samples, width), None), Kind::Bits)
            } else {
                (pack(samples, rows(source.channels)), Kind::Bytes)
            };
            result = (
                Some(packed),
                alpha.as_ref().map(|alpha| pack(alpha, rows(1))),
            );
            (*samples, *alpha) = (Vec::new(), None);
        }
        Self {
            source,
            pixels: result.0,
            alpha: result.1,
        }
    }
}

/// Eight pixels in a byte. Each row starts with a new byte.
fn bits(samples: &[u8], width: usize) -> Vec<u8> {
    let pack = |pixels: &[u8]| {
        let bit = |(at, value): (usize, &u8)| (value & 1) << (7 - at);
        pixels.iter().enumerate().map(bit).sum::<u8>()
    };
    let rows = samples.chunks(width);
    rows.flat_map(|row| row.chunks(8).map(pack)).collect()
}

impl FromImages {
    fn add_page(&self, pdf: &QPdf, image: &Ready) -> Result<()> {
        let source = &image.source;
        let (width, height) = natural_size(source);
        let turned = matches!(
            source.orientation,
            Turn::Rotate90 | Turn::Rotate270 | Turn::Rotate90FlipH | Turn::Rotate270FlipH
        );
        let Layout {
            page,
            at: (x, y),
            size: (w, h),
        } = if turned {
            self.layout(height, width)?
        } else {
            self.layout(width, height)?
        };
        // Where the right and the upper edge of the stored image go, and its lower left corner.
        let matrix = match source.orientation {
            Turn::NoTransforms => [w, 0.0, 0.0, h, x, y],
            Turn::FlipHorizontal => [-w, 0.0, 0.0, h, x + w, y],
            Turn::FlipVertical => [w, 0.0, 0.0, -h, x, y + h],
            Turn::Rotate180 => [-w, 0.0, 0.0, -h, x + w, y + h],
            Turn::Rotate90 => [0.0, -h, w, 0.0, x, y + h],
            Turn::Rotate270 => [0.0, h, -w, 0.0, x + w, y],
            Turn::Rotate90FlipH => [0.0, -h, -w, 0.0, x + w, y + h],
            Turn::Rotate270FlipH => [0.0, h, w, 0.0, x, y],
        };
        let matrix: Vec<String> = matrix.iter().map(|value| format!("{value:.4}")).collect();
        let content = format!("q {} cm /Image Do Q\n", matrix.join(" "));

        let real = |value| QPdfObject::from(pdf.new_real(value, 3));
        let images = pdf.new_dictionary_from([("/Image", add_image(pdf, image))]);
        let page = pdf.new_dictionary_from([
            ("/Type", pdf.new_name("/Page")),
            (
                "/MediaBox",
                pdf.new_array_from([real(0.0), real(0.0), real(page.0), real(page.1)])
                    .into(),
            ),
            (
                "/Resources",
                pdf.new_dictionary_from([("/XObject", images)]).into(),
            ),
            ("/Contents", pdf.new_stream(content).into_indirect()),
        ]);
        pdf.add_page(page.into_indirect(), false).map_err(error)
    }
}

/// Width and height in points of the image as it is stored.
fn natural_size(image: &PdfImage) -> (f64, f64) {
    // Scanners write the real value. Cameras and editors write 72 or 96 for no reason.
    let sensible = |dpi: &(f64, f64)| dpi.0 > 99.0 && dpi.1 > 99.0;
    let (x, y) = image
        .dpi
        .filter(sensible)
        .unwrap_or((DEFAULT_DPI, DEFAULT_DPI));
    (
        f64::from(image.width) * 72.0 / x,
        f64::from(image.height) * 72.0 / y,
    )
}

fn add_image(pdf: &QPdf, image: &Ready) -> QPdfObject {
    let source = &image.source;
    let stream = new_image(pdf, source, 8);
    let dictionary = stream.get_dictionary();
    let device = pdf.new_name(match source.channels {
        1 => "/DeviceGray",
        3 => "/DeviceRGB",
        _ => "/DeviceCMYK",
    });
    let space = match &source.icc {
        Some(icc) => {
            let profile = pdf.new_stream([]);
            pack(icc, None).store(pdf, &profile, None);
            let entries = profile.get_dictionary();
            entries.set("/N", pdf.new_integer(source.channels as i64));
            entries.set("/Alternate", device);
            pdf.new_array_from([pdf.new_name("/ICCBased"), profile.into_indirect()])
                .into()
        }
        None => device,
    };
    dictionary.set("/ColorSpace", space);
    if let Data::Jpeg { file, inverted } = &source.data {
        stream.replace_data(file, pdf.new_name("/DCTDecode"), pdf.new_null());
        if *inverted {
            let ends = [1, 0].repeat(source.channels).into_iter();
            let decode = ends.map(|end| QPdfObject::from(pdf.new_integer(end)));
            dictionary.set("/Decode", pdf.new_array_from(decode));
        }
    }
    let rows = |channels| Rows {
        width: source.width as usize,
        channels,
    };
    match &image.pixels {
        Some((packed, Kind::Bits)) => {
            dictionary.set("/BitsPerComponent", pdf.new_integer(1));
            packed.store(pdf, &stream, None);
        }
        Some((packed, Kind::Bytes)) => packed.store(pdf, &stream, Some(rows(source.channels))),
        None => {}
    }
    if let Some(alpha) = &image.alpha {
        let mask = new_image(pdf, source, 8);
        mask.get_dictionary()
            .set("/ColorSpace", pdf.new_name("/DeviceGray"));
        alpha.store(pdf, &mask, Some(rows(1)));
        dictionary.set("/SMask", mask.into_indirect());
    }
    stream.into_indirect()
}

fn new_image(pdf: &QPdf, image: &PdfImage, bits: i64) -> QPdfStream {
    let stream = pdf.new_stream([]);
    let dictionary: QPdfDictionary = stream.get_dictionary();
    dictionary.set("/Type", pdf.new_name("/XObject"));
    dictionary.set("/Subtype", pdf.new_name("/Image"));
    dictionary.set("/Width", pdf.new_integer(i64::from(image.width)));
    dictionary.set("/Height", pdf.new_integer(i64::from(image.height)));
    dictionary.set("/BitsPerComponent", pdf.new_integer(bits));
    stream
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_images() {
        let layout = |task: FromImages, width, height| {
            let layout = task.layout(width, height).unwrap();
            let round = |(x, y): (f64, f64)| (x.round() as i32, y.round() as i32);
            (round(layout.page), round(layout.at), round(layout.size))
        };
        let a4 = FromImages::default();
        assert_eq!(layout(a4, 100.0, 100.0), ((595, 842), (0, 123), (595, 595)));
        assert_eq!(layout(a4, 200.0, 100.0), ((842, 595), (0, 87), (842, 421)));
        let letter = FromImages {
            paper: Paper::Letter,
            orientation: Orientation::Portrait,
            margin: 25.4,
        };
        assert_eq!(
            layout(letter, 200.0, 100.0),
            ((612, 792), (72, 279), (468, 234))
        );
        let image = FromImages {
            paper: Paper::Image,
            margin: 25.4,
            ..a4
        };
        assert_eq!(
            layout(image, 200.0, 100.0),
            ((344, 244), (72, 72), (200, 100))
        );
        assert_eq!(layout(image, 28_800.0, 14_400.0).0, (14_400, 7_272));
        for margin in [-1.0, 105.0, f64::NAN] {
            assert!(FromImages { margin, ..a4 }.layout(1.0, 1.0).is_err());
        }
    }

    #[test]
    fn packs_bits() {
        let row = [255, 0, 255, 0, 0, 0, 0, 0, 255];
        assert_eq!(bits(&[row, row].concat(), 9), [0xA0, 0x80, 0xA0, 0x80]);
    }
}

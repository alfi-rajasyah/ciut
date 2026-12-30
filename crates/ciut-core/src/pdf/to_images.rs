use std::{
    fs,
    io::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings,
    hayro_interpret::{InterpreterSettings, InterpreterWarning},
    hayro_syntax::Pdf,
    render,
    vello_cpu::{color::palette::css::WHITE, peniko::ImageAlphaType},
};
use qpdf::QPdf;

use super::{
    Pages, Password,
    document::{error, open},
    parallel,
};
use crate::{
    Context, Destination, Error, Job, OutputFile, Result, Task,
    image::{Format, pdf::encode_page},
};

/// Protects the memory. A page of A4 at 1200 DPI has 139 million pixels.
const MAX_PIXELS: f32 = 2e8;
/// At the same time. Each pixel needs about 15 bytes.
const MAX_PIXELS_IN_WORK: f32 = 2e7;

/// Saves each page as an image.
#[derive(Clone, Debug)]
pub struct ToImages {
    /// `None` means all pages.
    pub pages: Option<Pages>,
    pub dpi: u16,
    /// JPG or PNG.
    pub format: Format,
    /// JPG quality from 1 to 100.
    pub quality: u8,
    /// Needed only if the PDF does not open without one.
    pub password: Option<Password>,
}

impl Default for ToImages {
    fn default() -> Self {
        Self {
            pages: None,
            dpi: 150,
            format: Format::Jpeg,
            quality: 85,
            password: None,
        }
    }
}

impl ToImages {
    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination)
    }

    fn check(&self) -> Result<()> {
        let problem = if !matches!(self.format, Format::Jpeg | Format::Png) {
            "pages can only become JPG or PNG images"
        } else if !(18..=2400).contains(&self.dpi) {
            "the DPI must be from 18 to 2400"
        } else if !(1..=100).contains(&self.quality) {
            "the quality must be from 1 to 100"
        } else {
            return Ok(());
        };
        Err(Error::InvalidOptions(problem.into()))
    }
}

impl Task for ToImages {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        self.check()?;
        let source = open(cx.input()?, self.password.as_ref())?;
        let count = source.get_num_pages().map_err(error)?;
        let indexes = match &self.pages {
            Some(pages) => pages.indexes(count)?,
            None => (0..count as usize).collect(),
        };
        let pdf = load(cx, source, count as usize)?;

        let incomplete = Arc::new(AtomicBool::new(false));
        let width = count.to_string().len();
        let pixels = indexes.iter().map(|index| {
            let (columns, rows) = self.size(&pdf, *index);
            columns * rows
        });
        let largest = pixels.fold(1.0, f32::max);
        let threads = (MAX_PIXELS_IN_WORK / largest).clamp(1.0, 4.0) as usize;
        let files = parallel::run(cx, indexes.len(), threads, |at| {
            let index = indexes[at];
            let number = index + 1;
            let warnings = Arc::clone(&incomplete);
            // The renderer may panic on a damaged file.
            let image = catch_unwind(AssertUnwindSafe(|| self.render(&pdf, index, warnings)))
                .unwrap_or_else(|_| Err(Error::Failed(format!("page {number} is damaged"))))?;
            let name = format!("page-{number:0width$}");
            let mut file = cx.create(&name, self.format.extension())?;
            file.write_all(&image)?;
            file.close();
            Ok(file)
        })?;
        if incomplete.load(Ordering::Relaxed) {
            cx.warn("Some images or fonts could not be read, so they may be missing.");
        }
        Ok(files)
    }
}

/// Opens the PDF for the renderer, without its password.
fn load(cx: &Context<'_>, source: QPdf, count: usize) -> Result<Pdf> {
    if !source.is_encrypted()
        && let Ok(pdf) = Pdf::new(fs::read(cx.input()?)?)
        && pdf.pages().len() == count
    {
        return Ok(pdf);
    }
    // qpdf can also repair more kinds of damage.
    let mut writer = source.writer();
    writer.preserve_encryption(false);
    let data = writer.write_to_memory().map_err(error)?;
    match Pdf::new(data) {
        Ok(pdf) if pdf.pages().len() == count => Ok(pdf),
        _ => Err(Error::InvalidInput("the pages cannot be read".into())),
    }
}

impl ToImages {
    /// Width and height of a page in pixels.
    fn size(&self, pdf: &Pdf, index: usize) -> (f32, f32) {
        let (width, height) = pdf.pages()[index].render_dimensions();
        let scale = f32::from(self.dpi) / 72.0;
        let pixels = |points: f32| (points * scale).round().max(1.0);
        (pixels(width), pixels(height))
    }

    fn render(&self, pdf: &Pdf, index: usize, incomplete: Arc<AtomicBool>) -> Result<Vec<u8>> {
        let page = &pdf.pages()[index];
        let (width, height) = page.render_dimensions();
        let (columns, rows) = self.size(pdf, index);
        let limit = f32::from(u16::MAX);
        if columns > limit || rows > limit || columns * rows > MAX_PIXELS {
            return Err(Error::InvalidOptions(format!(
                "page {} is too large for this DPI",
                index + 1
            )));
        }
        let settings = InterpreterSettings {
            warning_sink: Arc::new(move |warning| {
                if !matches!(warning, InterpreterWarning::UnresolvedAnnotationAppearance) {
                    incomplete.store(true, Ordering::Relaxed);
                }
            }),
            ..InterpreterSettings::default()
        };
        // The automatic hinter can need minutes for a damaged font.
        let rendering = RenderSettings {
            hinting: false,
            ..RenderSettings::default()
        };
        // The renderer rounds down, so the size is a little larger than needed. A cache for all
        // pages would keep all their images in memory.
        let image = render(
            page,
            &RenderCache::new(),
            &settings,
            &rendering,
            &PixmapSettings {
                x_scale: (columns + 0.01) / width,
                y_scale: (rows + 0.01) / height,
                bg_color: WHITE,
            },
        );
        let size = (u32::from(image.width()), u32::from(image.height()));
        let rgba = image.take_rgba8(ImageAlphaType::AlphaPremultiplied);
        encode_page(rgba, size, self.dpi, self.format, self.quality)
    }
}

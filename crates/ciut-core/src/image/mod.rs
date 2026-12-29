//! Image engine.

mod jpeg;
mod png;

use std::{fs, path::Path};

use crate::{Context, Error, Mode, OutputFile, Result, Task};

/// Compresses one image and keeps its format, metadata, and color profile.
#[derive(Clone, Copy, Debug, Default)]
pub struct Compress {
    pub mode: Mode,
}

impl Task for Compress {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let data = fs::read(input)?;
        // The content decides, because the extension can be wrong.
        let (extensions, encode): (&[&str], Encode) = if data.starts_with(jpeg::SIGNATURE) {
            (&["jpg", "jpeg"], jpeg::compress)
        } else if data.starts_with(png::SIGNATURE) {
            (&["png"], png::compress)
        } else {
            return Err(Error::Unsupported);
        };
        let mut file = cx.create("compressed", keep_extension(input, extensions))?;
        encode(&data, self.mode, cx, &mut file)?;
        Ok(vec![file])
    }
}

type Encode = fn(&[u8], Mode, &Context<'_>, &mut OutputFile) -> Result<()>;

/// The extension of the input if it fits the format, such as `JPG`, or else the usual one.
fn keep_extension<'a>(input: &'a Path, fitting: &[&'a str]) -> &'a str {
    input
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|current| fitting.iter().any(|fit| fit.eq_ignore_ascii_case(current)))
        .unwrap_or(fitting[0])
}

fn no_target() -> Error {
    Error::InvalidOptions("a target size is not supported for images yet".into())
}

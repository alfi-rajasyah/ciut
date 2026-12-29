use std::io::Write;

use oxipng::{Options, PngError, StripChunks};

use crate::{Context, Error, Mode, OutputFile, Preset, Result};

pub(super) const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Protects against a small file that expands to fill the memory.
const MAX_DECOMPRESSED_BYTES: usize = 1 << 30;

/// Lossless with every preset. A stronger preset only takes longer.
pub(super) fn compress(
    data: &[u8],
    mode: Mode,
    cx: &Context<'_>,
    output: &mut OutputFile,
) -> Result<()> {
    let options = Options {
        strip: StripChunks::None,
        max_decompressed_size: Some(MAX_DECOMPRESSED_BYTES),
        ..Options::from_preset(match mode {
            Mode::Preset(Preset::Light) => 1,
            Mode::Preset(Preset::Balanced) | Mode::Lossless => 3,
            Mode::Preset(Preset::Max) => 5,
            Mode::Target { .. } => return Err(super::no_target()),
        })
    };
    let result = oxipng::optimize_from_memory(data, &options).map_err(|error| match error {
        PngError::InflatedDataTooLong(_) => Error::Failed("the image is too large".into()),
        error => Error::InvalidInput(error.to_string()),
    })?;
    // oxipng cannot stop early.
    cx.check_cancelled()?;
    output.write_all(&result)?;
    cx.progress(1.0);
    Ok(())
}

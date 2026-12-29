//! Re-encodes 1-bit scans as JBIG2 without changing a pixel.
//!
//! Lossy JBIG2 can swap similar characters, such as 6 and 8, so Ciut never uses it. Each result
//! is decoded and compared with its source.

use fax::{Color, decoder};
use jbig2enc_rust::{
    BilevelImage, DocumentEncoder, Jbig2Config, Polarity,
    decode::{DecodeOptions, decode_embedded},
};
use qpdf::{QPdf, QPdfObjectLike, QPdfStream, StreamDecodeLevel};

use super::flate::pack;
use crate::pdf::object::{boolean, filters, integer, last_filter_params, size, stream};

/// Pages that share one symbol dictionary. Larger groups save more and use more memory.
pub(super) const GROUP_IMAGES: usize = 16;
pub(super) const GROUP_PIXELS: usize = 80_000_000;
const MAX_PIXELS: usize = 200_000_000;

/// A 1-bit image from the document, ready to be processed on another thread.
pub(super) struct Scan {
    id: u32,
    data: Vec<u8>,
    codec: Codec,
    /// Size of the stream in the file.
    encoded_len: usize,
    width: usize,
    height: usize,
}

enum Codec {
    Raw,
    Fax { black_is_1: bool },
    Jbig2 { globals: Option<Vec<u8>> },
}

impl Scan {
    pub(super) fn pixels(&self) -> usize {
        self.width * self.height
    }
}

pub(super) struct Encoded {
    ids: Vec<u32>,
    globals: Option<Vec<u8>>,
    streams: Vec<Vec<u8>>,
}

/// Reads a 1-bit image. Returns `None` if this module cannot improve it.
pub(super) fn read(image: &QPdfStream) -> Option<Scan> {
    let dictionary = image.get_dictionary();
    if !boolean(&dictionary, "/ImageMask") && integer(&dictionary, "/BitsPerComponent") != Some(1) {
        return None;
    }
    let width = size(&dictionary, "/Width").filter(|w| *w > 0)?;
    let height = size(&dictionary, "/Height").filter(|h| *h > 0)?;
    if width.checked_mul(height)? > MAX_PIXELS {
        return None;
    }
    let codec = match filters(&dictionary).last().map(String::as_str) {
        Some("/CCITTFaxDecode") => {
            let params = last_filter_params(&dictionary)?;
            if integer(&params, "/K").unwrap_or(0) >= 0
                || boolean(&params, "/EncodedByteAlign")
                || size(&params, "/Columns").unwrap_or(1728) != width
            {
                return None;
            }
            Codec::Fax {
                black_is_1: boolean(&params, "/BlackIs1"),
            }
        }
        Some("/JBIG2Decode") => {
            let globals =
                last_filter_params(&dictionary).and_then(|params| stream(&params, "/JBIG2Globals"));
            Codec::Jbig2 {
                globals: match globals {
                    Some(globals) => Some(
                        globals
                            .get_data(StreamDecodeLevel::Generalized)
                            .ok()?
                            .to_vec(),
                    ),
                    None => None,
                },
            }
        }
        Some("/FlateDecode" | "/LZWDecode" | "/RunLengthDecode") | None => Codec::Raw,
        _ => return None,
    };
    Some(Scan {
        id: image.get_id(),
        data: image
            .get_data(StreamDecodeLevel::Specialized)
            .ok()?
            .to_vec(),
        codec,
        encoded_len: image.get_data(StreamDecodeLevel::None).ok()?.len(),
        width,
        height,
    })
}

/// Returns packed rows with 1 for each pixel whose PDF sample is 0, which is what JBIG2 calls
/// black. Unused bits at the end of a row are 0.
fn decode(scan: &Scan) -> Option<Vec<u8>> {
    let (width, height) = (scan.width, scan.height);
    let row_bytes = width.div_ceil(8);
    let mut rows = match &scan.codec {
        Codec::Raw => {
            let samples = scan.data.get(..row_bytes * height)?;
            samples.iter().map(|byte| !byte).collect()
        }
        Codec::Fax { black_is_1 } => {
            let mut rows = Vec::with_capacity(row_bytes * height);
            let columns = width.try_into().ok()?;
            let lines = height.try_into().ok()?;
            decoder::decode_g4(scan.data.iter().copied(), columns, Some(lines), |line| {
                let start = rows.len();
                rows.resize(start + row_bytes, 0);
                for (x, color) in decoder::pels(line, columns).enumerate() {
                    if (color == Color::Black) != *black_is_1 {
                        rows[start + x / 8] |= 0x80 >> (x % 8);
                    }
                }
            })?;
            (rows.len() == row_bytes * height).then_some(rows)?
        }
        Codec::Jbig2 { globals } => {
            let options = DecodeOptions::default();
            let bitmap = decode_embedded(globals.as_deref(), &scan.data, &options).ok()?;
            let same = (bitmap.width() as usize, bitmap.height() as usize) == (width, height);
            same.then(|| bitmap.as_msb_bytes().to_vec())?
        }
    };
    if !width.is_multiple_of(8) {
        for row in rows.chunks_exact_mut(row_bytes) {
            row[row_bytes - 1] &= 0xFF << (8 - width % 8);
        }
    }
    Some(rows)
}

/// Repacks the images of a group that JBIG2 does not make smaller.
pub(super) fn repack(group: &[Scan]) -> Vec<(u32, Vec<u8>)> {
    group
        .iter()
        .filter(|scan| matches!(scan.codec, Codec::Raw))
        .map(|scan| (scan.id, pack(&scan.data, None).data, scan.encoded_len))
        .filter(|(_, packed, before)| packed.len() < *before)
        .map(|(id, packed, _)| (id, packed))
        .collect()
}

/// Encodes a group. Returns `None` if that saves nothing or is not exact.
pub(super) fn encode(group: &[Scan]) -> Option<Encoded> {
    // The two kinds of JBIG2: one stores repeated shapes once, the other stores plain pixels.
    let mut encoders = [Jbig2Config::text_lossless(), Jbig2Config::lossless()]
        .map(|config| DocumentEncoder::new(config).ok());
    let mut scans = Vec::new();
    for scan in group {
        let Some(rows) = decode(scan) else {
            continue;
        };
        let (width, height) = (scan.width.try_into().ok()?, scan.height.try_into().ok()?);
        let stride = scan.width.div_ceil(8);
        let page = BilevelImage::packed(width, height, stride, &rows, Polarity::OneIsBlack).ok()?;
        for slot in &mut encoders {
            if slot
                .as_mut()
                .is_some_and(|encoder| encoder.add_page(&page).is_err())
            {
                *slot = None;
            }
        }
        scans.push(scan);
    }
    let before: usize = scans.iter().map(|scan| scan.encoded_len).sum();
    let (globals, streams) = encoders
        .into_iter()
        .filter_map(|encoder| encoder?.finish_pdf().ok())
        .map(|output| {
            let globals = output.global_segments.filter(|globals| !globals.is_empty());
            (globals, output.page_streams)
        })
        .filter(|(globals, streams)| {
            streams.len() == scans.len() && total(globals, streams) < before
        })
        .min_by_key(|(globals, streams)| total(globals, streams))?;

    let options = DecodeOptions::default();
    let exact = scans.iter().zip(&streams).all(|(scan, stream)| {
        decode_embedded(globals.as_deref(), stream, &options).is_ok_and(|result| {
            (result.width() as usize, result.height() as usize) == (scan.width, scan.height)
                && decode(scan).as_ref() == Some(&result.as_msb_bytes().to_vec())
        })
    });
    exact.then(|| Encoded {
        ids: scans.iter().map(|scan| scan.id).collect(),
        globals,
        streams,
    })
}

fn total(globals: &Option<Vec<u8>>, streams: &[Vec<u8>]) -> usize {
    globals.as_ref().map_or(0, Vec::len) + streams.iter().map(Vec::len).sum::<usize>()
}

pub(super) fn apply(pdf: &QPdf, encoded: &Encoded) {
    let params = match &encoded.globals {
        Some(globals) => {
            let globals = pdf.new_stream(globals).into_indirect();
            pdf.new_dictionary_from([("/JBIG2Globals", globals)]).into()
        }
        None => pdf.new_null(),
    };
    for (id, data) in encoded.ids.iter().zip(&encoded.streams) {
        if let Some(image) = pdf.get_object_by_id(*id, 0) {
            QPdfStream::from(image).replace_data(data, pdf.new_name("/JBIG2Decode"), &params);
        }
    }
}

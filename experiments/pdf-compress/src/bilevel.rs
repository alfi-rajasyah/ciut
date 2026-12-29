//! Re-encodes 1-bit scans as JBIG2 without changing a pixel.
//!
//! Lossy JBIG2 can swap similar characters, so only the exact presets are used.

use jbig2enc_rust::{
    Array2, Jbig2Config,
    decode::{DecodeOptions, decode_embedded},
    encode_document_pdf_split,
};
use qpdf::{
    QPdf, QPdfDictionary, QPdfObjectLike, QPdfObjectType, QPdfScalar, QPdfStream, StreamDecodeLevel,
};

use crate::image::{integer, last_filter};

/// Pages that share one symbol dictionary. Larger groups save more and use more memory.
const GROUP: usize = 16;

pub struct Scan {
    /// 1 where the PDF sample is 0, which is what JBIG2 calls black.
    pixels: Array2<u8>,
    encoded_len: usize,
}

pub fn decode(stream: &QPdfStream) -> Option<Scan> {
    let dict = stream.get_dictionary();
    let is_mask = dict.get("/ImageMask").is_some_and(|m| m.as_bool());
    if !is_mask && integer(&dict, "/BitsPerComponent") != Some(1) {
        return None;
    }
    let (width, height) = (integer(&dict, "/Width")?, integer(&dict, "/Height")?);
    let encoded_len = stream.get_data(StreamDecodeLevel::None).ok()?.len();
    let data = stream.get_data(StreamDecodeLevel::Specialized).ok()?;
    let pixels = match last_filter(&dict).as_deref() {
        Some("/CCITTFaxDecode") => decode_fax(&data, &dict, width, height)?,
        Some("/FlateDecode" | "/LZWDecode" | "/RunLengthDecode") | None => {
            let row = width.div_ceil(8);
            if data.len() < row * height {
                return None;
            }
            Array2::from_shape_fn((height, width), |(y, x)| {
                1 - (data[y * row + x / 8] >> (7 - x % 8) & 1)
            })
        }
        _ => return None,
    };
    Some(Scan {
        pixels,
        encoded_len,
    })
}

fn decode_fax(
    data: &[u8],
    dict: &QPdfDictionary,
    width: usize,
    height: usize,
) -> Option<Array2<u8>> {
    let params = dict.get("/DecodeParms")?;
    let params: QPdfDictionary = match params.get_type() {
        QPdfObjectType::Array => qpdf::QPdfArray::from(params).iter().last()?.into(),
        _ => params.into(),
    };
    let flag = |key| params.get(key).is_some_and(|v| v.as_bool());
    let group = params.get("/K").map_or(0, |k| QPdfScalar::from(k).as_i64());
    if group >= 0
        || flag("/EncodedByteAlign")
        || integer(&params, "/Columns").unwrap_or(1728) != width
    {
        return None;
    }
    let (black, white) = if flag("/BlackIs1") { (0, 1) } else { (1, 0) };
    let mut pixels = Vec::with_capacity(width * height);
    fax::decoder::decode_g4(
        data.iter().copied(),
        width as u32,
        Some(height as u32),
        |line| {
            pixels.extend(
                fax::decoder::pels(line, width as u32)
                    .map(|c| if c == fax::Color::Black { black } else { white }),
            );
        },
    )?;
    Array2::from_shape_vec((height, width), pixels).ok()
}

/// Returns how many images were replaced.
pub fn recompress(pdf: &QPdf, scans: &[(QPdfStream, Scan)]) -> usize {
    scans
        .chunks(GROUP)
        .map(|group| recompress_group(pdf, group).unwrap_or(0))
        .sum()
}

fn recompress_group(pdf: &QPdf, group: &[(QPdfStream, Scan)]) -> Option<usize> {
    let pages: Vec<_> = group.iter().map(|(_, scan)| scan.pixels.clone()).collect();
    let before: usize = group.iter().map(|(_, scan)| scan.encoded_len).sum();
    let (globals, streams) = [Jbig2Config::text_lossless(), Jbig2Config::lossless()]
        .iter()
        .filter_map(|config| encode_document_pdf_split(&pages, config).ok())
        .map(|output| {
            (
                output.global_segments.filter(|g| !g.is_empty()),
                output.page_streams,
            )
        })
        .min_by_key(|(globals, streams)| size(globals, streams))?;
    if size(&globals, &streams) >= before || streams.len() != pages.len() {
        return None;
    }
    let exact = pages.iter().zip(&streams).all(|(page, stream)| {
        decode_embedded(globals.as_deref(), stream, &DecodeOptions::default()).is_ok_and(
            |decoded| {
                page.indexed_iter()
                    .all(|((y, x), p)| decoded.get(x as u32, y as u32) == (*p == 1))
            },
        )
    });
    if !exact {
        eprintln!("warning: a JBIG2 result differed from its source and was discarded");
        return None;
    }

    let shared = globals.map(|data| pdf.new_stream(data).into_indirect());
    for ((stream, _), data) in group.iter().zip(&streams) {
        let params = match &shared {
            Some(shared) => pdf
                .new_dictionary_from([("/JBIG2Globals", shared.clone())])
                .into(),
            None => pdf.new_null(),
        };
        stream.replace_data(data, pdf.new_name("/JBIG2Decode"), params);
    }
    Some(group.len())
}

fn size(globals: &Option<Vec<u8>>, streams: &[Vec<u8>]) -> usize {
    globals.as_ref().map_or(0, Vec::len) + streams.iter().map(Vec::len).sum::<usize>()
}

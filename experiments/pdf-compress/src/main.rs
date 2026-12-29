//! Stage 0 prototype of PDF compression, built with the engines that the product plans to use.
//!
//! Usage: pdf-compress INPUT OUTPUT [DPI] [QUALITY]
//!
//! Text and vectors stay as they are. Only images lose data.

mod bilevel;
mod content;
mod image;

use std::{collections::BTreeMap, env, error::Error, fs, process::ExitCode};

use libdeflater::{CompressionLvl, Compressor};
use qpdf::{ObjectStreamMode, QPdf, QPdfObjectLike, QPdfObjectType, QPdfStream, StreamDecodeLevel};

#[derive(Clone, Copy)]
pub struct Preset {
    dpi: f64,
    quality: f32,
}

const BALANCED: Preset = Preset {
    dpi: 150.0,
    quality: 70.0,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let [input, output, rest @ ..] = args.as_slice() else {
        eprintln!("usage: pdf-compress INPUT OUTPUT [DPI] [QUALITY]");
        return ExitCode::from(2);
    };
    let preset = Preset {
        dpi: rest
            .first()
            .and_then(|v| v.parse().ok())
            .unwrap_or(BALANCED.dpi),
        quality: rest
            .get(1)
            .and_then(|v| v.parse().ok())
            .unwrap_or(BALANCED.quality),
    };
    match compress(input, output, preset) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn compress(input: &str, output: &str, preset: Preset) -> Result<(), Box<dyn Error>> {
    let original = fs::read(input)?;
    let pdf = QPdf::read_from_memory(&original)?;

    let mut drawn = content::DrawnSizes::new();
    let pages = pdf.get_pages()?;
    for page in &pages {
        content::collect(page, &mut drawn);
    }

    let mut images: BTreeMap<&str, usize> = BTreeMap::new();
    let count = pdf
        .get_trailer()
        .and_then(|t| image::integer(&t, "/Size"))
        .unwrap_or(0) as u32;
    let mut scans = Vec::new();
    for id in 1..count {
        let Some(object) = pdf
            .get_object_by_id(id, 0)
            .filter(|o| o.get_type() == QPdfObjectType::Stream)
        else {
            continue;
        };
        let stream: QPdfStream = object.into();
        let dict = stream.get_dictionary();
        if dict
            .get("/Subtype")
            .is_some_and(|s| s.get_type() == QPdfObjectType::Name && s.as_name() == "/Image")
        {
            if let Some(scan) = bilevel::decode(&stream) {
                *images.entry("1-bit").or_default() += 1;
                scans.push((stream, scan));
                continue;
            }
            let outcome = image::recompress(&pdf, &stream, drawn.get(&id).copied(), preset);
            let label = match outcome {
                image::Outcome::Replaced => "replaced",
                image::Outcome::Kept(reason) => reason,
            };
            *images.entry(label).or_default() += 1;
            if matches!(outcome, image::Outcome::Replaced) {
                continue;
            }
        }
        deflate(&pdf, &stream);
    }

    let shrunk = bilevel::recompress(&pdf, &scans);
    images.insert("1-bit replaced", shrunk);

    let mut writer = pdf.writer();
    writer
        .object_stream_mode(ObjectStreamMode::Generate)
        .compress_streams(true);
    let result = writer.write_to_memory()?;
    let kept_original = result.len() >= original.len();
    fs::write(output, if kept_original { &original } else { &result })?;
    println!(
        "{} -> {} bytes{}, {} pages, images {images:?}",
        original.len(),
        result.len(),
        if kept_original {
            " (kept original)"
        } else {
            ""
        },
        pages.len(),
    );
    Ok(())
}

/// Recompresses a stream losslessly when that makes it smaller.
fn deflate(pdf: &QPdf, stream: &QPdfStream) {
    let Ok(raw) = stream.get_data(StreamDecodeLevel::None) else {
        return;
    };
    let filter = stream.get_dictionary().get("/Filter");
    let lossless = filter.is_none_or(|f| {
        matches!(
            f.to_string().trim_matches(['[', ']', ' ']),
            "/FlateDecode" | "/LZWDecode" | "null" | ""
        )
    });
    if !lossless {
        return;
    }
    let Ok(plain) = stream.get_data(StreamDecodeLevel::Generalized) else {
        return;
    };
    let mut compressor = Compressor::new(CompressionLvl::best());
    let mut packed = vec![0; compressor.zlib_compress_bound(plain.len())];
    let Ok(size) = compressor.zlib_compress(&plain, &mut packed) else {
        return;
    };
    if size < raw.len() {
        stream.replace_data(
            &packed[..size],
            pdf.new_name("/FlateDecode"),
            pdf.new_null(),
        );
    }
}

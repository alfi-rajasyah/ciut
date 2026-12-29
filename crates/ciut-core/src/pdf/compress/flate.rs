//! Lossless compression of streams.

use libdeflater::{CompressionLvl, Compressor};
use qpdf::{QPdf, QPdfStream};

/// Above this size, the best level costs too much time for what it saves.
const LARGE: usize = 8 << 20;

/// The shape of raw pixels.
#[derive(Clone, Copy, Debug)]
pub(in crate::pdf) struct Rows {
    pub(in crate::pdf) width: usize,
    pub(in crate::pdf) channels: usize,
}

pub(in crate::pdf) struct Packed {
    pub(in crate::pdf) data: Vec<u8>,
    /// Whether the rows have PNG filters.
    pub(in crate::pdf) filtered: bool,
}

impl Packed {
    /// Makes this the data of `stream`. `rows` must be the same as for [`pack`].
    pub(in crate::pdf) fn store(&self, pdf: &QPdf, stream: &QPdfStream, rows: Option<Rows>) {
        let params = match rows.filter(|_| self.filtered) {
            Some(rows) => pdf
                .new_dictionary_from([
                    ("/Predictor", pdf.new_integer(15)),
                    ("/Columns", pdf.new_integer(rows.width as i64)),
                    ("/Colors", pdf.new_integer(rows.channels as i64)),
                ])
                .into(),
            None => pdf.new_null(),
        };
        stream.replace_data(&self.data, pdf.new_name("/FlateDecode"), params);
    }
}

/// Compresses data. With `rows`, it also tries filters that make smooth pixels smaller.
pub(in crate::pdf) fn pack(data: &[u8], rows: Option<Rows>) -> Packed {
    let plain = Packed {
        data: deflate(data),
        filtered: false,
    };
    let Some(rows) = rows else {
        return plain;
    };
    let filtered = Packed {
        data: deflate(&filter(data, rows)),
        filtered: true,
    };
    if filtered.data.len() < plain.data.len() {
        filtered
    } else {
        plain
    }
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let level = if data.len() > LARGE { 9 } else { 12 };
    let mut compressor = Compressor::new(CompressionLvl::new(level).unwrap_or_default());
    let mut packed = vec![0; compressor.zlib_compress_bound(data.len())];
    // The buffer has the size that libdeflate asked for, so this cannot fail.
    let length = compressor.zlib_compress(data, &mut packed).unwrap_or(0);
    packed.truncate(length);
    packed
}

/// Applies the PNG filter to each row that gives the smallest sum of differences.
fn filter(data: &[u8], Rows { width, channels }: Rows) -> Vec<u8> {
    let row_bytes = width * channels;
    let mut out = Vec::with_capacity(data.len() + data.len() / row_bytes);
    let zeros = vec![0; row_bytes];
    let mut above = zeros.as_slice();
    let mut best = Vec::with_capacity(row_bytes);
    let mut candidate = Vec::with_capacity(row_bytes);
    for row in data.chunks_exact(row_bytes) {
        let mut best_filter = 0;
        let mut best_sum = u64::MAX;
        for kind in 0..=4 {
            candidate.clear();
            candidate.extend(row.iter().enumerate().map(|(at, value)| {
                let left = if at >= channels {
                    row[at - channels]
                } else {
                    0
                };
                let corner = if at >= channels {
                    above[at - channels]
                } else {
                    0
                };
                let guess = match kind {
                    0 => 0,
                    1 => left,
                    2 => above[at],
                    3 => ((u16::from(left) + u16::from(above[at])) / 2) as u8,
                    _ => paeth(left, above[at], corner),
                };
                value.wrapping_sub(guess)
            }));
            let sum = candidate
                .iter()
                .map(|value| u64::from(value.cast_signed().unsigned_abs()))
                .sum();
            if sum < best_sum {
                (best_sum, best_filter) = (sum, kind);
                std::mem::swap(&mut best, &mut candidate);
            }
        }
        out.push(best_filter);
        out.extend_from_slice(&best);
        above = row;
    }
    out
}

fn paeth(left: u8, above: u8, corner: u8) -> u8 {
    let guess = i16::from(left) + i16::from(above) - i16::from(corner);
    let distance = |value: u8| (guess - i16::from(value)).abs();
    if distance(left) <= distance(above) && distance(left) <= distance(corner) {
        left
    } else if distance(above) <= distance(corner) {
        above
    } else {
        corner
    }
}

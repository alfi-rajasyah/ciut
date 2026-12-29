mod bilevel;
mod flate;
mod font;
mod image;

use std::{
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    num::NonZeroUsize,
    path::PathBuf,
    thread,
};

use qpdf::{
    QPdf, QPdfObject, QPdfObjectLike, QPdfObjectType as Type, QPdfStream, StreamDecodeLevel,
};

use self::flate::Rows;
use super::{
    Password,
    content::{self, Usage},
    document::{error, is_clean, objects, open, verify, warn_about, write, writer},
    object::{as_array, as_dict, as_stream, filters, name, size, stream},
};
use crate::{Context, Destination, Error, Job, Mode, OutputFile, Preset, Result, Task};

/// How to store the color and gray images of a PDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSettings {
    /// Images with more dots per inch than this on the page become smaller.
    pub dpi: u16,
    /// JPEG quality from 1 to 100.
    pub quality: u8,
}

impl ImageSettings {
    const fn new(dpi: u16, quality: u8) -> Self {
        Self { dpi, quality }
    }

    fn check(self) -> Result<Self> {
        if !(18..=2400).contains(&self.dpi) {
            return Err(Error::InvalidOptions(
                "the DPI must be from 18 to 2400".into(),
            ));
        }
        if !(1..=100).contains(&self.quality) {
            return Err(Error::InvalidOptions(
                "the quality must be from 1 to 100".into(),
            ));
        }
        Ok(self)
    }
}

impl From<Preset> for ImageSettings {
    fn from(preset: Preset) -> Self {
        match preset {
            Preset::Light => Self::new(220, 85),
            Preset::Balanced => Self::new(150, 70),
            Preset::Max => Self::new(100, 50),
        }
    }
}

/// The steps for a target size, from the best quality to the lowest that is acceptable.
const STEPS: [ImageSettings; 10] = [
    ImageSettings::new(300, 90),
    ImageSettings::new(220, 85),
    ImageSettings::new(200, 80),
    ImageSettings::new(170, 75),
    ImageSettings::new(150, 70),
    ImageSettings::new(130, 60),
    ImageSettings::new(115, 50),
    ImageSettings::new(100, 45),
    ImageSettings::new(85, 38),
    ImageSettings::new(72, 30),
];

/// Makes a PDF smaller. Text and vectors stay text and vectors, and 1-bit scans keep every
/// pixel. Only color and gray images lose data.
#[derive(Clone, Debug, Default)]
pub struct Compress {
    pub mode: Mode,
    /// Replaces the image settings of a preset. Other modes ignore it.
    pub images: Option<ImageSettings>,
    /// Needed only if the PDF does not open without one. The result keeps the password.
    pub password: Option<Password>,
}

impl Task for Compress {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let output = cx.create("compressed", "pdf")?;
        let output = match self.mode {
            Mode::Lossless => self.compress(cx, output, None, true)?,
            Mode::Preset(preset) => {
                let settings = self.images.unwrap_or(preset.into()).check()?;
                // Hints only matter on screens with a low resolution, so just the best preset
                // keeps them.
                self.compress(cx, output, Some(settings), preset == Preset::Light)?
            }
            Mode::Target {
                bytes,
                keep_smallest,
            } => self.compress_to(cx, output, bytes, keep_smallest)?,
        };
        cx.progress(1.0);
        Ok(vec![output])
    }
}

impl Compress {
    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination).only_if_smaller()
    }

    fn open(&self, cx: &Context<'_>) -> Result<QPdf> {
        open(cx.input()?, self.password.as_ref())
    }

    fn compress(
        &self,
        cx: &Context<'_>,
        output: OutputFile,
        settings: Option<ImageSettings>,
        keep_hints: bool,
    ) -> Result<OutputFile> {
        let pdf = self.open(cx)?;
        warn_about(cx, &pdf);
        let usage = compress_lossless(cx, &pdf, keep_hints)?;
        if let Some(settings) = settings {
            let images = find_images(&pdf);
            let mut done = 0;
            each_parallel(
                cx,
                images
                    .iter()
                    .filter_map(|(id, is_mask)| read_image(&pdf, &usage, *id, *is_mask)),
                |source| image::encode(&source, settings),
                |encoded| {
                    done += 1;
                    cx.progress(0.5 + 0.4 * done as f32 / images.len() as f32);
                    if let Some(encoded) = encoded {
                        image::apply(&pdf, &encoded);
                    }
                },
            )?;
        }
        self.save(cx, &pdf, output)
    }

    fn save(&self, cx: &Context<'_>, pdf: &QPdf, output: OutputFile) -> Result<OutputFile> {
        let output = write(cx, &writer(pdf), output)?;
        self.verify(cx, pdf, output)
    }

    fn verify(&self, cx: &Context<'_>, pdf: &QPdf, output: OutputFile) -> Result<OutputFile> {
        let pages = pdf.get_num_pages().map_err(error)? as usize;
        verify(cx, &output, self.password.as_ref(), pages, || {
            !pdf.more_warnings() && self.open(cx).is_ok_and(|input| is_clean(&input))
        })?;
        Ok(output)
    }

    fn compress_to(
        &self,
        cx: &Context<'_>,
        mut output: OutputFile,
        target: u64,
        keep_smallest: bool,
    ) -> Result<OutputFile> {
        warn_about(cx, &self.open(cx)?);
        // The size is an estimate until the file is written. If it is too large, the next round
        // aims lower.
        let mut goal = target;
        loop {
            let pdf = self.open(cx)?;
            let usage = compress_lossless(cx, &pdf, false)?;
            output = write(cx, &writer(&pdf), output)?;
            if output.bytes()? <= target {
                return self.verify(cx, &pdf, output);
            }
            let is_smallest = shrink_images(cx, &pdf, &usage, output.bytes()?, goal)?;
            output = write(cx, &writer(&pdf), output)?;
            let bytes = output.bytes()?;

            if bytes <= target || is_smallest && keep_smallest {
                return self.verify(cx, &pdf, output);
            }
            if is_smallest {
                return Err(Error::TargetNotReached { smallest: bytes });
            }
            goal = goal.saturating_sub(bytes - target + target / 200 + 1);
        }
    }
}

/// Applies the best step whose estimated size is not above `goal`, or else the last step.
/// Returns whether that was the last step. `bytes` is the size of the file before this.
fn shrink_images(
    cx: &Context<'_>,
    pdf: &QPdf,
    usage: &Usage,
    bytes: u64,
    goal: u64,
) -> Result<bool> {
    let images = find_images(pdf);
    let encode = |settings| -> Result<(u64, Vec<image::Encoded>)> {
        let mut saved = 0;
        let mut results = Vec::new();
        each_parallel(
            cx,
            images
                .iter()
                .filter_map(|(id, is_mask)| read_image(pdf, usage, *id, *is_mask)),
            |source| image::encode(&source, settings),
            |encoded| {
                if let Some(encoded) = encoded {
                    saved += encoded.saved();
                    results.push(encoded);
                }
            },
        )?;
        Ok((bytes.saturating_sub(saved), results))
    };

    let last = STEPS.len() - 1;
    let (mut low, mut high) = (0, last);
    let mut best = None;
    let mut round = 0;
    while low <= high {
        let step = (low + high) / 2;
        let (size, results) = encode(STEPS[step])?;
        round += 1;
        cx.progress(0.5 + 0.1 * round as f32);
        // A goal of 0 is out of reach, whatever the estimate says.
        if size <= goal && goal > 0 {
            best = Some((step, results));
            if step == 0 {
                break;
            }
            high = step - 1;
        } else {
            low = step + 1;
        }
    }
    let (step, results) = match best {
        Some(best) => best,
        None => (last, encode(STEPS[last])?.1),
    };
    for encoded in &results {
        image::apply(pdf, encoded);
    }
    Ok(step == last)
}

/// Object IDs of all images, and whether they are the mask of another image.
fn find_images(pdf: &QPdf) -> Vec<(u32, bool)> {
    let mut masks = HashSet::new();
    let mut images = Vec::new();
    for (id, object) in objects(pdf) {
        let Some(dictionary) = as_stream(object).map(|stream| stream.get_dictionary()) else {
            continue;
        };
        if name(&dictionary, "/Subtype").as_deref() == Some("/Image") {
            images.push(id);
            masks.extend(stream(&dictionary, "/SMask").map(|mask| mask.get_id()));
        }
    }
    images
        .into_iter()
        .map(|id| (id, masks.contains(&id)))
        .collect()
}

fn read_image(pdf: &QPdf, usage: &Usage, id: u32, is_mask: bool) -> Option<image::Source> {
    let image = pdf.get_object_by_id(id, 0).and_then(as_stream)?;
    image::read(&image, usage.images.get(&id).copied(), is_mask)
}

/// Makes the file smaller without a change that anyone can see.
fn compress_lossless(cx: &Context<'_>, pdf: &QPdf, keep_hints: bool) -> Result<Usage> {
    remove_private_data(pdf);
    merge_duplicates(cx, pdf)?;
    cx.progress(0.05);
    let usage = content::analyze(cx, pdf)?;
    cx.progress(0.1);

    let mut finished: HashSet<u32> = HashSet::new();
    each_parallel(
        cx,
        font::collect(pdf, &usage).into_iter(),
        |file| {
            let font = font::shrink(&file, keep_hints)?;
            Some((file.id, font.len(), flate::pack(&font, None).data))
        },
        |result| {
            let Some((id, length, packed)) = result else {
                return;
            };
            if let Some(font) = pdf.get_object_by_id(id, 0).and_then(as_stream)
                && replace_if_smaller(pdf, &font, &packed, pdf.new_null())
            {
                let length = pdf.new_integer(length as i64);
                font.get_dictionary().set("/Length1", length);
                finished.insert(id);
            }
        },
    )?;
    cx.progress(0.15);

    let mut scans = Vec::new();
    let mut streams = Vec::new();
    for (id, object) in objects(pdf) {
        let Some(object) = as_stream(object).filter(|_| !finished.contains(&id)) else {
            continue;
        };
        if is_image(&object)
            && let Some(scan) = bilevel::read(&object)
        {
            scans.push(scan);
        } else {
            streams.push(id);
        }
    }
    let total = streams.len().max(1) as f32;
    let mut done = 0;
    each_parallel(
        cx,
        streams
            .into_iter()
            .map(|id| pdf.get_object_by_id(id, 0).and_then(as_stream))
            .map(|object| Repack::read(&object?)),
        |repack| repack.and_then(Repack::run),
        |result| {
            done += 1;
            cx.progress(0.15 + 0.15 * done as f32 / total);
            if let Some(result) = result {
                result.apply(pdf);
            }
        },
    )?;
    compress_scans(cx, pdf, scans)?;
    cx.progress(0.5);
    Ok(usage)
}

fn compress_scans(cx: &Context<'_>, pdf: &QPdf, scans: Vec<bilevel::Scan>) -> Result<()> {
    let mut groups: Vec<Vec<bilevel::Scan>> = Vec::new();
    let mut pixels = 0;
    for scan in scans {
        let fits = pixels + scan.pixels() <= bilevel::GROUP_PIXELS;
        match groups.last_mut() {
            Some(group) if fits && group.len() < bilevel::GROUP_IMAGES => {
                pixels += scan.pixels();
                group.push(scan);
            }
            _ => {
                pixels = scan.pixels();
                groups.push(vec![scan]);
            }
        }
    }
    let total = groups.len() as f32;
    let mut done = 0;
    each_parallel(
        cx,
        groups.into_iter(),
        |group| bilevel::encode(&group).ok_or_else(|| bilevel::repack(&group)),
        |result| {
            done += 1;
            cx.progress(0.3 + 0.2 * done as f32 / total);
            match result {
                Ok(encoded) => bilevel::apply(pdf, &encoded),
                Err(repacked) => {
                    for (id, data) in repacked {
                        if let Some(image) = pdf.get_object_by_id(id, 0).and_then(as_stream) {
                            replace_if_smaller(pdf, &image, &data, pdf.new_null());
                        }
                    }
                }
            }
        },
    )
}

/// Runs `work` on several threads. `items` and `done` run on this thread, because qpdf cannot
/// leave it.
fn each_parallel<T: Send, R: Send>(
    cx: &Context<'_>,
    mut items: impl Iterator<Item = T>,
    work: impl Fn(T) -> R + Sync,
    mut done: impl FnMut(R),
) -> Result<()> {
    let threads = thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(8);
    loop {
        cx.check_cancelled()?;
        let batch: Vec<T> = items.by_ref().take(threads).collect();
        if batch.is_empty() {
            return Ok(());
        }
        let results: Vec<_> = thread::scope(|scope| {
            let work = &work;
            let running: Vec<_> = batch
                .into_iter()
                .map(|item| scope.spawn(move || work(item)))
                .collect();
            running.into_iter().map(|thread| thread.join()).collect()
        });
        // A decoder that panics on a damaged image must not stop the job. The image stays.
        results.into_iter().flatten().for_each(&mut done);
    }
}

fn is_image(object: &QPdfStream) -> bool {
    name(&object.get_dictionary(), "/Subtype").as_deref() == Some("/Image")
}

fn replace_if_smaller(pdf: &QPdf, object: &QPdfStream, packed: &[u8], params: QPdfObject) -> bool {
    let smaller = object
        .get_data(StreamDecodeLevel::None)
        .is_ok_and(|current| packed.len() < current.len());
    if smaller {
        object.replace_data(packed, pdf.new_name("/FlateDecode"), params);
    }
    smaller
}

/// A stream without image compression, ready to be packed better on another thread.
struct Repack {
    id: u32,
    data: Vec<u8>,
    rows: Option<Rows>,
    encoded_len: usize,
}

struct Repacked {
    id: u32,
    packed: flate::Packed,
    rows: Option<Rows>,
}

impl Repack {
    fn read(object: &QPdfStream) -> Option<Self> {
        let dictionary = object.get_dictionary();
        // qpdf writes these two itself.
        if matches!(
            name(&dictionary, "/Type").as_deref(),
            Some("/ObjStm" | "/XRef")
        ) {
            return None;
        }
        let lossless = filters(&dictionary).iter().all(|filter| {
            matches!(
                filter.as_str(),
                "/FlateDecode" | "/LZWDecode" | "/ASCII85Decode" | "/ASCIIHexDecode"
            )
        });
        if !lossless {
            return None;
        }
        let data = object
            .get_data(StreamDecodeLevel::Generalized)
            .ok()?
            .to_vec();
        let rows = is_image(object)
            .then(|| {
                let space = dictionary.get("/ColorSpace")?;
                let rows = Rows {
                    width: size(&dictionary, "/Width")?,
                    channels: image::color_channels(&space)?,
                };
                let height = size(&dictionary, "/Height")?;
                let bytes = rows.width.checked_mul(rows.channels)?.checked_mul(height)?;
                let fits = size(&dictionary, "/BitsPerComponent") == Some(8) && bytes > 0;
                (fits && data.len() == bytes).then_some(rows)
            })
            .flatten();
        Some(Self {
            id: object.get_id(),
            encoded_len: object.get_data(StreamDecodeLevel::None).ok()?.len(),
            data,
            rows,
        })
    }

    fn run(self) -> Option<Repacked> {
        let packed = flate::pack(&self.data, self.rows);
        (packed.data.len() < self.encoded_len).then_some(Repacked {
            id: self.id,
            packed,
            rows: self.rows,
        })
    }
}

impl Repacked {
    fn apply(&self, pdf: &QPdf) {
        let Some(object) = pdf.get_object_by_id(self.id, 0).and_then(as_stream) else {
            return;
        };
        let params = match self.rows.filter(|_| self.packed.filtered) {
            Some(rows) => pdf
                .new_dictionary_from([
                    ("/Predictor", pdf.new_integer(15)),
                    ("/Columns", pdf.new_integer(rows.width as i64)),
                    ("/Colors", pdf.new_integer(rows.channels as i64)),
                ])
                .into(),
            None => pdf.new_null(),
        };
        object.replace_data(&self.packed.data, pdf.new_name("/FlateDecode"), params);
    }
}

/// Removes previews and the private data of the program that made the file.
fn remove_private_data(pdf: &QPdf) {
    for (_, object) in objects(pdf) {
        let dictionary = match object.get_type() {
            Type::Stream => QPdfStream::from(object).get_dictionary(),
            Type::Dictionary => object.into(),
            _ => continue,
        };
        for key in ["/PieceInfo", "/Thumb"] {
            if dictionary.has(key) {
                dictionary.remove(key);
            }
        }
    }
}

/// Stores equal streams, such as a logo on each page, only once.
fn merge_duplicates(cx: &Context<'_>, pdf: &QPdf) -> Result<()> {
    let mut first: HashMap<u64, u32> = HashMap::new();
    let mut copies: HashMap<u32, QPdfObject> = HashMap::new();
    let content = |id: u32| {
        let object = pdf.get_object_by_id(id, 0).and_then(as_stream)?;
        let data = object.get_data(StreamDecodeLevel::None).ok()?;
        Some((object.get_dictionary().to_string(), data))
    };
    for (id, object) in objects(pdf) {
        if object.get_type() != Type::Stream {
            continue;
        }
        cx.check_cancelled()?;
        let Some((dictionary, data)) = content(id) else {
            continue;
        };
        let mut hasher = DefaultHasher::new();
        (&dictionary, &data[..]).hash(&mut hasher);
        let known = *first.entry(hasher.finish()).or_insert(id);
        if known != id
            && content(known).is_some_and(|other| other.0 == dictionary && other.1[..] == data[..])
            && let Some(original) = pdf.get_object_by_id(known, 0)
        {
            copies.insert(id, original);
        }
    }
    if !copies.is_empty() {
        for (_, object) in objects(pdf) {
            replace_references(&object, &copies);
        }
    }
    Ok(())
}

fn replace_references(object: &QPdfObject, copies: &HashMap<u32, QPdfObject>) {
    let replacement = |child: &QPdfObject| {
        if child.is_indirect() {
            return copies.get(&child.get_id());
        }
        replace_references(child, copies);
        None
    };
    if let Some(mut array) = as_array(object.clone()) {
        for index in 0..array.len() {
            if let Some(original) = array.get(index).as_ref().and_then(replacement) {
                array.set(index, original);
            }
        }
        return;
    }
    let dictionary = match as_stream(object.clone()) {
        Some(stream) => Some(stream.get_dictionary()),
        None => as_dict(object.clone()),
    };
    if let Some(dictionary) = dictionary {
        for key in dictionary.keys() {
            if let Some(original) = dictionary.get(&key).as_ref().and_then(replacement) {
                dictionary.set(&key, original);
            }
        }
    }
}

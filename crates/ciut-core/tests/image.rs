//! Runs the image engine on the test files in `corpus/images`, which other tools made.

use std::{
    ffi::OsStr,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use av1oxide_image::AvifDecoder;
use ciut_core::{
    Destination, Error, Event, EventKind, Job, Mode, Outcome, Preset, Queue, Task, compress,
    image::{Compress, Crop, Edit, Format, Resize, Rotate},
};
use image::{
    DynamicImage, ImageDecoder, ImageReader,
    codecs::{jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder},
    metadata::Orientation,
};
use tempfile::TempDir;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../corpus/images")
        .join(name)
}

fn files(extensions: &[&str]) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(corpus(""))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let extension = path.extension().and_then(OsStr::to_str).unwrap();
            extensions.contains(&extension)
                && !name.starts_with("damaged")
                && !name.starts_with("animated")
        })
        .collect();
    files.sort();
    assert!(!files.is_empty());
    files
}

fn run(job: Job) -> Outcome {
    let (sender, events) = mpsc::channel();
    let queue = Queue::new(NonZeroUsize::MIN, move |event| {
        let _ = sender.send(event);
    });
    queue.submit(job);
    events
        .iter()
        .find_map(|event: Event| match event.kind {
            EventKind::Finished(outcome) => Some(outcome),
            _ => None,
        })
        .unwrap()
}

/// Runs the task and returns the saved file, also if it is larger than the input.
fn result(task: impl Task, input: &Path, folder: &TempDir) -> PathBuf {
    let destination = Destination::Folder(folder.path().to_owned());
    match run(Job::new(task, vec![input.to_owned()], destination)) {
        Outcome::Done(report) => report.outputs[0].path.clone(),
        other => panic!("{}: {other:?}", input.display()),
    }
}

fn error(task: impl Task, input: &Path) -> Error {
    let folder = TempDir::new().unwrap();
    let destination = Destination::Folder(folder.path().to_owned());
    let outcome = run(Job::new(task, vec![input.to_owned()], destination));
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
    match outcome {
        Outcome::Failed(error) => error,
        other => panic!("{}: {other:?}", input.display()),
    }
}

struct Opened {
    image: DynamicImage,
    orientation: Orientation,
    icc: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
    xmp: Option<Vec<u8>>,
}

fn open(path: &Path) -> Opened {
    fn read(mut decoder: impl ImageDecoder, upright: bool) -> Opened {
        Opened {
            orientation: match upright {
                true => Orientation::NoTransforms,
                false => decoder.orientation().unwrap(),
            },
            icc: decoder.icc_profile().unwrap(),
            exif: decoder.exif_metadata().unwrap(),
            xmp: decoder.xmp_metadata().unwrap(),
            image: DynamicImage::from_decoder(decoder).unwrap(),
        }
    }
    let file = std::io::BufReader::new(fs::File::open(path).unwrap());
    match path.extension().and_then(OsStr::to_str).unwrap() {
        "jpg" => read(JpegDecoder::new(file).unwrap(), false),
        "png" => read(PngDecoder::new(file).unwrap(), false),
        "webp" => read(WebPDecoder::new(file).unwrap(), false),
        // The orientation in EXIF has no meaning in AVIF.
        "avif" => read(AvifDecoder::new(file).unwrap(), true),
        _ => Opened {
            image: ImageReader::open(path).unwrap().decode().unwrap(),
            orientation: Orientation::NoTransforms,
            icc: None,
            exif: None,
            xmp: None,
        },
    }
}

/// The mean difference of all samples, from 0 to 255. Invisible colors do not count.
fn difference(a: &DynamicImage, b: &DynamicImage) -> f64 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let visible = |image: &DynamicImage| {
        let mut pixels = image.to_rgba8();
        for pixel in pixels.pixels_mut() {
            let alpha = u16::from(pixel.0[3]);
            for sample in &mut pixel.0[..3] {
                *sample = (u16::from(*sample) * alpha / 255) as u8;
            }
        }
        pixels.into_raw()
    };
    let (a, b) = (visible(a), visible(b));
    let sum: u64 = a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b) as u64).sum();
    sum as f64 / a.len() as f64
}

#[test]
fn compresses_every_format_and_keeps_the_picture_and_its_metadata() {
    let folder = TempDir::new().unwrap();
    for input in files(&["jpg", "png", "webp", "avif"]) {
        let before = open(&input);
        // AVIF takes about a second for each file in a debug build.
        let presets = match input.extension() {
            Some(extension) if extension == "avif" => &[Preset::Balanced],
            _ => &Preset::ALL[..],
        };
        for &preset in presets {
            let mode = preset.into();
            let after = open(&result(Compress { mode }, &input, &folder));
            let name = format!("{} {preset}", input.display());
            let difference = difference(&before.image, &after.image);
            assert!(difference < 6.0, "{name}: {difference}");
            assert_eq!(
                before.image.color().has_alpha(),
                after.image.color().has_alpha(),
                "{name}"
            );
            assert_eq!(before.orientation, after.orientation, "{name}");
            assert!(before.icc == after.icc, "{name}");
            assert!(before.xmp == after.xmp, "{name}");
            assert_eq!(before.exif.is_some(), after.exif.is_some(), "{name}");
        }
    }
}

#[test]
fn lossless_does_not_change_a_pixel() {
    let folder = TempDir::new().unwrap();
    for input in files(&["png", "webp"]) {
        let mode = Mode::Lossless;
        let after = open(&result(Compress { mode }, &input, &folder));
        let name = input.display();
        let before = open(&input).image;
        assert_eq!(before.to_rgba16(), after.image.to_rgba16(), "{name}");
    }
    for name in ["baseline.jpg", "rgb.avif"] {
        let mode = Mode::Lossless;
        let error = error(Compress { mode }, &corpus(name));
        assert_eq!(error.code(), "invalid_options");
    }
}

fn target(bytes: u64, keep_smallest: bool) -> Compress {
    Compress {
        mode: Mode::Target {
            bytes,
            keep_smallest,
        },
    }
}

fn length(path: &Path) -> u64 {
    fs::metadata(path).unwrap().len()
}

#[test]
fn never_exceeds_the_target_size() {
    let folder = TempDir::new().unwrap();
    for name in [
        "baseline.jpg",
        "cmyk.jpg",
        "gps.png",
        "rgba.png",
        "lossy.webp",
        "lossless.webp",
        "rgb.avif",
    ] {
        let input = corpus(name);
        let bytes = length(&input) * 6 / 10;
        let output = result(target(bytes, false), &input, &folder);
        let reached = length(&output);
        assert!(reached <= bytes, "{name}: {reached} > {bytes}");
        let (before, after) = (open(&input), open(&output));
        let difference = difference(&before.image, &after.image);
        assert!(difference < 10.0, "{name}: {difference}");
        assert!(before.icc == after.icc, "{name}");
    }
}

#[test]
fn reports_the_smallest_size_if_the_target_is_not_possible() {
    for name in ["baseline.jpg", "rgb.png", "lossy.webp", "rgb.avif"] {
        let input = corpus(name);
        let Error::TargetNotReached { smallest } = error(target(100, false), &input) else {
            panic!("{name}");
        };
        let folder = TempDir::new().unwrap();
        let output = result(target(100, true), &input, &folder);
        assert_eq!(length(&output), smallest, "{name}");
    }
}

#[test]
fn does_not_change_a_file_below_the_target_size() {
    let mode = Mode::Target {
        bytes: 10_000_000,
        keep_smallest: false,
    };
    let folder = TempDir::new().unwrap();
    let input = folder.path().join("photo.jpg");
    fs::copy(corpus("baseline.jpg"), &input).unwrap();
    let outcome = run(compress(input, mode, Destination::BesideInput).unwrap());
    assert!(matches!(outcome, Outcome::NotSmaller { .. }), "{outcome:?}");
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
}

#[test]
fn reduces_the_colors_of_a_png_only_if_the_preset_allows_it() {
    let folder = TempDir::new().unwrap();
    // Noise makes it hard to compress without loss.
    let input = folder.path().join("soft.png");
    image::RgbaImage::from_fn(300, 200, |x, y| {
        let wave = ((x as f32 / 9.0).sin() * (y as f32 / 7.0).cos() * 40.0) as i32;
        let noise = (x * 7919 + y * 104_729) % 251 % 5;
        let light = (150 + wave) as u8 + noise as u8;
        image::Rgba([light, light / 2 + (x / 4) as u8, 90, 255 - (y / 2) as u8])
    })
    .save(&input)
    .unwrap();
    let before = open(&input).image;
    let [light, balanced, max] = Preset::ALL.map(|preset| {
        let mode = preset.into();
        let output = result(Compress { mode }, &input, &folder);
        (length(&output), difference(&before, &open(&output).image))
    });
    assert_eq!(light.1, 0.0);
    assert!(balanced.0 < light.0 && balanced.1 > 0.0 && balanced.1 < 3.0);
    assert!(max.0 <= balanced.0 && max.1 < 3.0);
}

#[test]
fn rejects_damaged_and_animated_images() {
    for (name, code) in [
        ("damaged-baseline.jpg", "invalid_input"),
        ("damaged-rgb.png", "invalid_input"),
        ("damaged-lossy.webp", "invalid_input"),
        ("damaged-rgb.avif", "invalid_input"),
        ("animated.webp", "invalid_options"),
        ("rgb.bmp", "unsupported"),
    ] {
        let error = error(Compress::default(), &corpus(name));
        assert_eq!(error.code(), code, "{name}: {error}");
    }
}

#[test]
fn offers_compression_only_for_supported_extensions() {
    let job = |name: &str| compress(name.into(), Preset::Balanced, Destination::BesideInput);
    for name in ["a.jpg", "a.JPEG", "a.png", "a.webp", "a.avif"] {
        assert!(job(name).is_ok(), "{name}");
    }
    for name in ["a.bmp", "a.tif", "a.tiff", "a.txt", "a"] {
        assert!(matches!(job(name), Err(Error::Unsupported)), "{name}");
    }
}

/// The picture as a viewer shows it.
fn upright(opened: Opened) -> DynamicImage {
    let mut image = opened.image;
    image.apply_orientation(opened.orientation);
    image
}

/// Everything about `path` in one buffer, to search for text that must be gone.
fn contains(path: &Path, text: &[u8]) -> bool {
    let data = fs::read(path).unwrap();
    data.windows(text.len()).any(|part| part == text)
}

#[test]
fn converts_every_image_to_every_format() {
    let folder = TempDir::new().unwrap();
    for input in files(&["jpg", "png", "webp", "avif", "bmp", "tif"]) {
        let name = input.file_name().unwrap().to_str().unwrap();
        let before = open(&input);
        let icc = before.icc.clone();
        let before = upright(before);
        for format in Format::ALL {
            let edit = Edit {
                format: Some(format),
                ..Edit::default()
            };
            if name == "hdr.avif" && format != Format::Avif {
                assert_eq!(error(edit, &input).code(), "invalid_options");
                continue;
            }
            let output = result(edit, &input, &folder);
            let label = format!("{name} to {}", format.extension());
            assert_eq!(output.extension().unwrap(), format.extension());
            let after = open(&output);
            assert_eq!(after.orientation, Orientation::NoTransforms, "{label}");
            if name == "cmyk-profile.jpg" && format != Format::Jpeg {
                // The reference does not use the color profile. Another test checks the colors.
                assert_eq!(after.image.width(), before.width(), "{label}");
                assert!(after.icc.is_none(), "{label}");
                continue;
            }
            if format != Format::Jpeg {
                assert_eq!(
                    before.color().has_alpha(),
                    after.image.color().has_alpha(),
                    "{label}"
                );
            } else if before.color().has_alpha() {
                let mut white = image::RgbaImage::from_pixel(
                    before.width(),
                    before.height(),
                    image::Rgba([255; 4]),
                );
                image::imageops::overlay(&mut white, &before.to_rgba8(), 0, 0);
                let flat = DynamicImage::ImageRgba8(white);
                assert!(difference(&flat, &after.image) < 6.0, "{label}");
                continue;
            }
            let difference = difference(&before, &after.image);
            assert!(difference < 6.0, "{label}: {difference}");
            if icc.is_some() {
                assert!(icc == after.icc, "{label}");
            }
            if name == "profile-p3.avif" {
                // This file has numbers for its colors instead of a profile.
                assert!(after.icc.is_some() || format == Format::Avif, "{label}");
            }
        }
    }
}

#[test]
fn removes_metadata_but_keeps_the_pixels_the_orientation_and_the_profile() {
    let folder = TempDir::new().unwrap();
    let edit = Edit {
        strip_metadata: true,
        ..Edit::default()
    };
    for input in files(&["jpg", "png", "webp", "avif"]) {
        let name = input.display();
        let output = result(edit, &input, &folder);
        let (before, after) = (open(&input), open(&output));
        assert!(before.image == after.image, "{name}");
        assert_eq!(before.orientation, after.orientation, "{name}");
        assert!(before.icc == after.icc, "{name}");
        // The test files with metadata have these words in it.
        for word in [&b"private"[..], b"Camera", b"GPSL", b"exif:GPS"] {
            assert!(!contains(&output, word), "{name}");
        }
    }
    for name in ["gps.jpg", "gps.png", "gps.webp", "gps.avif"] {
        assert!(contains(&corpus(name), b"Camera"), "{name}");
        // Also if the pixels change.
        for format in Format::ALL {
            let edit = Edit {
                resize: Some(Resize::Percent(50.0)),
                format: Some(format),
                ..edit
            };
            let output = result(edit, &corpus(name), &folder);
            let after = open(&output);
            assert!(after.exif.is_none() && after.xmp.is_none(), "{name}");
            assert!(!contains(&output, b"Camera"), "{name}");
        }
    }
}

#[test]
fn keeps_metadata_when_the_pixels_change() {
    let folder = TempDir::new().unwrap();
    for name in ["gps.jpg", "gps.png", "gps.webp", "gps.avif"] {
        for format in Format::ALL {
            let edit = Edit {
                crop: Some(Crop::Ratio(1, 1)),
                format: Some(format),
                ..Edit::default()
            };
            let after = open(&result(edit, &corpus(name), &folder));
            let label = format!("{name} to {}", format.extension());
            let camera = |exif: &Vec<u8>| exif.windows(6).any(|part| part == b"Camera");
            assert!(after.exif.as_ref().is_some_and(camera), "{label}");
            assert_eq!(
                after.xmp.is_some(),
                open(&corpus(name)).xmp.is_some(),
                "{label}"
            );
            assert_eq!(after.orientation, Orientation::NoTransforms, "{label}");
        }
    }
}

#[test]
fn rotates_crops_and_resizes_what_the_user_sees() {
    let folder = TempDir::new().unwrap();
    // The file is 160x120, but a viewer turns it.
    let input = corpus("orientation-6.jpg");
    let mut expected = upright(open(&input));
    assert_eq!((expected.width(), expected.height()), (120, 160));

    let edit = Edit {
        rotate: Some(Rotate::Right),
        ..Edit::default()
    };
    let rotated = result(edit, &input, &folder);
    assert_eq!(rotated.file_stem().unwrap(), "orientation-6-rotated");
    expected = expected.rotate90();
    assert!(difference(&expected, &open(&rotated).image) < 6.0);

    let edit = Edit {
        crop: Some(Crop::Area {
            x: 20,
            y: 10,
            width: 100,
            height: 50,
        }),
        ..edit
    };
    let cropped = result(edit, &input, &folder);
    assert_eq!(cropped.file_stem().unwrap(), "orientation-6-edited");
    expected = expected.crop_imm(20, 10, 100, 50);
    assert!(difference(&expected, &open(&cropped).image) < 6.0);

    let edit = Edit {
        resize: Some(Resize::Width(40)),
        ..edit
    };
    let resized = open(&result(edit, &input, &folder)).image;
    assert_eq!((resized.width(), resized.height()), (40, 20));

    let edit = Edit {
        crop: Some(Crop::Size(161, 10)),
        ..edit
    };
    assert_eq!(error(edit, &input).code(), "invalid_options");
}

#[test]
fn edits_every_kind_of_pixels() {
    let folder = TempDir::new().unwrap();
    for input in files(&["jpg", "png", "webp", "avif", "bmp", "tif"]) {
        let edit = Edit {
            rotate: Some(Rotate::Left),
            resize: Some(Resize::Exact(33, 21)),
            ..Edit::default()
        };
        let output = result(edit, &input, &folder);
        let image = open(&output).image;
        let name = input.display();
        assert_eq!((image.width(), image.height()), (33, 21), "{name}");
    }
}

#[test]
fn stops_at_once_when_cancelled() {
    let folder = TempDir::new().unwrap();
    let input = folder.path().join("large.png");
    // Noise, which takes oxipng many seconds in a debug build.
    let mut state = 1u32;
    image::RgbImage::from_fn(3000, 2000, |_, _| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb([(state >> 8) as u8, (state >> 16) as u8, (state >> 24) as u8])
    })
    .save(&input)
    .unwrap();

    let (sender, events) = mpsc::channel();
    let queue = Queue::new(NonZeroUsize::MIN, move |event: Event| {
        let _ = sender.send(event.kind);
    });
    let id = queue.submit(compress(input, Preset::Max, Destination::BesideInput).unwrap());
    assert!(matches!(events.recv().unwrap(), EventKind::Started));
    std::thread::sleep(Duration::from_millis(300));
    let cancelled = Instant::now();
    queue.cancel(id);
    let outcome = events.iter().find_map(|event| match event {
        EventKind::Finished(outcome) => Some(outcome),
        _ => None,
    });
    assert!(matches!(outcome, Some(Outcome::Cancelled)), "{outcome:?}");
    assert!(cancelled.elapsed() < Duration::from_millis(500));
    // Only the input. No temporary file.
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
}

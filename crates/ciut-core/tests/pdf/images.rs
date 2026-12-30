use std::{
    fs,
    path::{Path, PathBuf},
};

use ciut_core::{
    Destination, Error, Outcome,
    image::Format,
    pdf::{FromImages, Orientation, Pages, Paper, Password, Protect, ToImages},
};
use image::{DynamicImage, GrayImage, ImageFormat, Luma, Rgb, RgbImage, Rgba, RgbaImage};
use qpdf::{QPdf, QPdfDictionary, QPdfStream};
use tempfile::TempDir;

use super::{Builder, Finished, contents, open, run_job};

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255; 3];

fn to_images(input: &Path, task: ToImages) -> Finished {
    run_job(task.job(input.to_owned(), Destination::BesideInput))
}

fn from_images(inputs: &[PathBuf], task: FromImages) -> Finished {
    run_job(task.job(inputs.to_vec(), Destination::BesideInput))
}

fn png() -> ToImages {
    ToImages {
        dpi: 72,
        format: Format::Png,
        ..ToImages::default()
    }
}

fn names(files: &[PathBuf]) -> Vec<&str> {
    files
        .iter()
        .filter_map(|file| file.file_name()?.to_str())
        .collect()
}

/// A red upper left corner, a green upper right one, a blue lower left one, and white.
fn corners(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        Rgb(match (x < width / 2, y < height / 2) {
            (true, true) => RED,
            (false, true) => GREEN,
            (true, false) => BLUE,
            (false, false) => WHITE,
        })
    })
}

/// Upper left, upper right, lower left, and lower right.
fn read_corners(file: &Path) -> [[u8; 3]; 4] {
    let image = image::open(file).unwrap().to_rgb8();
    let (right, bottom) = (image.width() * 3 / 4, image.height() * 3 / 4);
    let (left, top) = (image.width() / 4, image.height() / 4);
    // JPG changes the colors a little.
    let at = |x, y| {
        image
            .get_pixel(x, y)
            .0
            .map(|v| if v > 127 { 255 } else { 0 })
    };
    [
        at(left, top),
        at(right, top),
        at(left, bottom),
        at(right, bottom),
    ]
}

fn save(folder: &TempDir, name: &str, image: impl Into<DynamicImage>) -> PathBuf {
    let path = folder.path().join(name);
    image.into().save(&path).unwrap();
    path
}

fn the_image(pdf: &QPdf, page: usize) -> QPdfStream {
    let page: &QPdfDictionary = &pdf.get_pages().unwrap()[page];
    let dictionary = |parent: &QPdfDictionary, key| QPdfDictionary::from(parent.get(key).unwrap());
    let images = dictionary(&dictionary(page, "/Resources"), "/XObject");
    images.get("/Image").unwrap().into()
}

#[test]
fn saves_pages_as_images() {
    let mut builder = Builder::new();
    builder.page("1 0 0 rg 0 0 200 300 re f", "");
    builder.page("0 g 0 0 100 300 re f", "/Rotate 90");
    builder.page("0 0 1 rg 0 0 200 300 re f", "");
    let (_folder, input) = builder.save();

    let task = ToImages {
        dpi: 144,
        ..ToImages::default()
    };
    let files = to_images(&input, task).outputs();
    assert_eq!(
        names(&files),
        ["input-page-1.jpg", "input-page-2.jpg", "input-page-3.jpg"]
    );
    let data = fs::read(&files[0]).unwrap();
    assert_eq!(data[13..18], [1, 0, 144, 0, 144]);
    let sizes = files.iter().map(image::image_dimensions);
    let sizes: Vec<_> = sizes.map(Result::unwrap).collect();
    assert_eq!(sizes, [(400, 600), (600, 400), (400, 600)]);
    // The left half goes to the top.
    let black = [0; 3];
    assert_eq!(read_corners(&files[1]), [black, black, WHITE, WHITE]);
    // Without color, the file has only gray.
    let page = image::open(&files[1]).unwrap();
    assert!(!page.color().has_color());

    let task = ToImages {
        pages: Some("3,1".parse::<Pages>().unwrap()),
        ..png()
    };
    let files = to_images(&input, task).outputs();
    assert_eq!(names(&files), ["input-page-3.png", "input-page-1.png"]);
    assert_eq!(read_corners(&files[0]), [BLUE; 4]);
    assert_eq!(read_corners(&files[1]), [RED; 4]);
}

#[test]
fn refuses_images_that_are_not_possible() {
    let mut builder = Builder::new();
    builder.page("", "/MediaBox [0 0 14400 14400]");
    let (_folder, input) = builder.save();
    let tasks = [
        ToImages {
            format: Format::WebP,
            ..png()
        },
        ToImages { dpi: 0, ..png() },
        ToImages {
            quality: 0,
            ..png()
        },
        ToImages { dpi: 300, ..png() },
        ToImages {
            pages: Some("2".parse().unwrap()),
            ..png()
        },
    ];
    for task in tasks {
        let outcome = to_images(&input, task).outcome;
        assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));
    }
}

#[test]
fn a_locked_pdf_needs_its_password() {
    let mut builder = Builder::new();
    builder.page("1 0 0 rg 0 0 200 300 re f", "");
    let (_folder, input) = builder.save();
    let lock = Protect::new(Password::new("pw"));
    let locked = run_job(lock.job(input, Destination::BesideInput)).output();

    let outcome = to_images(&locked, png()).outcome;
    assert!(matches!(outcome, Outcome::Failed(Error::PasswordRequired)));
    let task = ToImages {
        password: Some(Password::new("pw")),
        ..png()
    };
    assert_eq!(read_corners(&to_images(&locked, task).output()), [RED; 4]);
}

#[test]
fn makes_a_pdf_from_images() {
    let folder = tempfile::tempdir().unwrap();
    let photo = save(&folder, "photo.jpg", corners(80, 40));
    let color = save(&folder, "color.png", corners(40, 80));
    let gray = GrayImage::from_fn(20, 20, |x, _| Luma([x as u8 * 10]));
    let gray = save(&folder, "gray.webp", gray);
    let scan = GrayImage::from_fn(20, 20, |x, _| Luma([if x < 9 { 0 } else { 255 }]));
    let scan = save(&folder, "scan.bmp", scan);
    let clear = RgbaImage::from_fn(20, 20, |x, _| {
        Rgba([255, 0, 0, if x < 10 { 0 } else { 255 }])
    });
    let clear = save(&folder, "clear.tiff", clear);

    let inputs = [photo, color, gray, scan, clear];
    let finished = from_images(&inputs, FromImages::default());
    assert!(finished.warnings.is_empty());
    let output = finished.output();
    assert_eq!(output.file_name().unwrap(), "photo.pdf");
    let pdf = open(&output);
    assert_eq!(pdf.get_num_pages().unwrap(), 5);

    let entry = |page, key: &str| {
        let image = the_image(&pdf, page).get_dictionary();
        image.get(key).map(|value| value.to_string())
    };
    // The pixels of a JPG stay as they are.
    assert_eq!(entry(0, "/Filter").unwrap(), "/DCTDecode");
    let data = the_image(&pdf, 0).get_data(qpdf::StreamDecodeLevel::None);
    let original = image::open(&inputs[0]).unwrap();
    let stored = image::load_from_memory_with_format(&data.unwrap(), ImageFormat::Jpeg);
    assert_eq!(stored.unwrap(), original);
    assert_eq!(entry(1, "/ColorSpace").unwrap(), "/DeviceRGB");
    assert_eq!(entry(3, "/BitsPerComponent").unwrap(), "1");
    assert!(entry(4, "/SMask").is_some());

    let pages = to_images(&output, png()).outputs();
    // A wide image gets a wide page.
    assert_eq!(image::image_dimensions(&pages[0]).unwrap(), (842, 595));
    assert_eq!(image::image_dimensions(&pages[1]).unwrap(), (595, 842));
    assert_eq!(read_corners(&pages[1]), [RED, GREEN, BLUE, WHITE]);
    let black = [0; 3];
    assert_eq!(read_corners(&pages[3]), [black, WHITE, black, WHITE]);
    assert_eq!(read_corners(&pages[4]), [WHITE, RED, WHITE, RED]);
}

#[test]
fn turns_photos_like_their_camera_says() {
    let folder = tempfile::tempdir().unwrap();
    let photo = save(&folder, "photo.jpg", corners(80, 40));
    let photo = fs::read(photo).unwrap();
    let expected = [
        [RED, GREEN, BLUE, WHITE],
        [GREEN, RED, WHITE, BLUE],
        [WHITE, BLUE, GREEN, RED],
        [BLUE, WHITE, RED, GREEN],
        [RED, BLUE, GREEN, WHITE],
        [BLUE, RED, WHITE, GREEN],
        [WHITE, GREEN, BLUE, RED],
        [GREEN, WHITE, RED, BLUE],
    ];
    let mut inputs = Vec::new();
    for orientation in 1..=8 {
        let exif = [
            b"\xFF\xE1\0\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0",
            &[orientation][..],
            &[0; 6],
        ]
        .concat();
        let file = [&photo[..2], &exif, &photo[2..]].concat();
        let path = folder.path().join(format!("{orientation}.jpg"));
        fs::write(&path, file).unwrap();
        inputs.push(path);
    }
    let task = FromImages {
        paper: Paper::Image,
        ..FromImages::default()
    };
    let output = from_images(&inputs, task).output();
    let pages = to_images(&output, png()).outputs();
    for (page, expected) in pages.iter().zip(expected) {
        assert_eq!(read_corners(page), expected, "{page:?}");
    }
    // 80 × 40 pixels at 150 DPI.
    assert_eq!(image::image_dimensions(&pages[0]).unwrap(), (38, 19));
    assert_eq!(image::image_dimensions(&pages[5]).unwrap(), (19, 38));
}

#[test]
fn an_image_keeps_its_size() {
    let mut builder = Builder::new();
    builder.page("1 0 0 rg 0 0 100 150 re f", "");
    let (_folder, input) = builder.save();
    for format in [Format::Png, Format::Jpeg] {
        let task = ToImages {
            dpi: 200,
            format,
            ..ToImages::default()
        };
        let image = to_images(&input, task).output();
        let task = FromImages {
            paper: Paper::Image,
            orientation: Orientation::Landscape,
            margin: 0.0,
        };
        let pdf = open(&from_images(&[image], task).output());
        let size: Vec<f64> = pdf.get_pages().unwrap()[0]
            .get("/MediaBox")
            .unwrap()
            .to_string()
            .split_whitespace()
            .filter_map(|number| number.parse().ok())
            .collect();
        assert!((size[2] - 200.0).abs() < 0.3 && (size[3] - 300.0).abs() < 0.3);
        assert_eq!(contents(&pdf).len(), 1);
    }
}

#[test]
fn a_damaged_image_makes_no_pdf() {
    let folder = tempfile::tempdir().unwrap();
    let good = save(&folder, "good.png", corners(4, 4));
    let bad = folder.path().join("bad.jpg");
    fs::write(&bad, b"\xFF\xD8\xFF\xE0 not an image").unwrap();
    let finished = from_images(&[good, bad], FromImages::default());
    assert!(matches!(finished.outcome, Outcome::Failed(_)));
    // The two images, and no temporary file.
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
}

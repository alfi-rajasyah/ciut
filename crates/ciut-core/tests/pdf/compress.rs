use std::{fs, path::Path};

use ciut_core::{
    Destination, Error, Mode, Outcome, Preset,
    pdf::{Compress, ImageSettings, Password},
};
use qpdf::{QPdf, QPdfObjectLike, QPdfScalar};
use tempfile::TempDir;

use super::{Builder, Finished, contents, files_in, image, open, raw_len, run, run_job};

const SIDE: usize = 900;

/// A photo with soft shapes and some noise, as RGB.
fn photo() -> Vec<u8> {
    let mut noise = 1u32;
    (0..SIDE * SIDE * 3)
        .map(|at| {
            noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let (x, y) = (at / 3 % SIDE, at / 3 / SIDE);
            ((x * (at % 3 + 1) + y) / 8 % 200) as u8 + (noise >> 28) as u8
        })
        .collect()
}

/// Two pages that show the same photo at 648 DPI, stored twice.
fn photos() -> Builder {
    let mut builder = Builder::new();
    let photo = photo();
    for _ in 0..2 {
        let image = builder.stream(
            "/Type /XObject /Subtype /Image /Width 900 /Height 900 /BitsPerComponent 8 \
             /ColorSpace /DeviceRGB",
            &photo,
        );
        builder.page(
            "q 100 0 0 100 50 50 cm /Im Do Q",
            &format!("/Resources << /XObject << /Im {image} >> >>"),
        );
    }
    builder
}

fn compress(path: &Path, task: Compress) -> Finished {
    run_job(task.job(path.to_path_buf(), Destination::BesideInput))
}

fn width(pdf: &QPdf) -> i64 {
    let dictionary = image(&pdf.get_page(0).unwrap()).get_dictionary();
    QPdfScalar::from(dictionary.get("/Width").unwrap()).as_i64()
}

#[test]
fn shrinks_images_to_their_size_on_the_page() {
    let (_folder, input) = photos().save();
    let before = contents(&open(&input));
    let result = compress(&input, Compress::default());

    let output = result.output();
    assert_eq!(output.file_name().unwrap(), "input-compressed.pdf");
    let pdf = open(&output);
    assert_eq!(contents(&pdf), before);
    // 100 points at 150 DPI.
    assert_eq!(width(&pdf), 208);
    let ids = [0, 1].map(|page| image(&pdf.get_page(page).unwrap()).get_id());
    assert_eq!(ids[0], ids[1], "equal images are stored once");
    assert!(result.warnings.is_empty());
}

#[test]
fn custom_settings_replace_those_of_the_preset() {
    let (_folder, input) = photos().save();
    let images = Some(ImageSettings {
        dpi: 72,
        quality: 40,
    });
    let task = Compress {
        images,
        ..Default::default()
    };
    assert_eq!(width(&open(&compress(&input, task).output())), 100);

    let images = Some(ImageSettings {
        dpi: 72,
        quality: 0,
    });
    let task = Compress {
        images,
        ..Default::default()
    };
    let outcome = compress(&input, task).outcome;
    assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));
}

#[test]
fn lossless_keeps_every_pixel() {
    let (_folder, input) = photos().save();
    let mode = Mode::Lossless;
    let output = compress(
        &input,
        Compress {
            mode,
            ..Default::default()
        },
    )
    .output();
    let pixels = image(&open(&output).get_page(0).unwrap());
    let pixels = pixels
        .get_data(qpdf::StreamDecodeLevel::Generalized)
        .unwrap();
    assert!(pixels[..] == photo()[..]);
}

#[test]
fn stores_scans_as_jbig2() {
    let mut builder = Builder::new();
    // 1000 × 1000 pixels with rows of small squares.
    let scan: Vec<u8> = (0..1000 * 125)
        .map(|at| {
            if at / 125 % 20 < 9 && at % 3 == 0 {
                0x0F
            } else {
                0xFF
            }
        })
        .collect();
    let image_ref = builder.stream(
        "/Type /XObject /Subtype /Image /Width 1000 /Height 1000 /BitsPerComponent 1 \
         /ColorSpace /DeviceGray",
        &scan,
    );
    let resources = format!("/Resources << /XObject << /Im {image_ref} >> >>");
    builder.page("200 0 0 300 0 0 cm /Im Do", &resources);
    let (_folder, input) = builder.save();
    let before = raw_len(&image(&open(&input).get_page(0).unwrap()));

    let pdf = open(&compress(&input, Compress::default()).output());
    let scan = image(&pdf.get_page(0).unwrap());
    let filter = scan.get_dictionary().get("/Filter").unwrap();
    assert_eq!(filter.as_name(), "/JBIG2Decode");
    assert!(raw_len(&scan) < before);
    assert_eq!(width(&pdf), 1000);
}

#[test]
fn reaches_a_target_size() {
    let (folder, input) = photos().save();
    let target = |bytes, keep_smallest| Compress {
        mode: Mode::Target {
            bytes,
            keep_smallest,
        },
        ..Default::default()
    };
    let output = compress(&input, target(20_000, false)).output();
    assert!(fs::metadata(&output).unwrap().len() <= 20_000);
    assert_eq!(open(&output).get_num_pages().unwrap(), 2);

    let files = files_in(folder.path());
    let outcome = compress(&input, target(500, false)).outcome;
    let Outcome::Failed(Error::TargetNotReached { smallest }) = outcome else {
        panic!("expected a missed target, got {outcome:?}");
    };
    assert_eq!(files_in(folder.path()), files);

    let output = compress(&input, target(500, true)).output();
    let bytes = fs::metadata(output).unwrap().len();
    // The ID in the file differs, so the compressed size can vary by a few bytes.
    assert!(bytes.abs_diff(smallest) < 50);
}

#[test]
fn keeps_the_password() {
    let (_folder, input): (TempDir, _) = photos().save_encrypted("secret");
    let with = |password: Option<&str>| {
        let password = password.map(Password::new);
        compress(
            &input,
            Compress {
                password,
                ..Default::default()
            },
        )
    };
    assert!(matches!(
        with(None).outcome,
        Outcome::Failed(Error::PasswordRequired)
    ));
    assert!(matches!(
        with(Some("no")).outcome,
        Outcome::Failed(Error::WrongPassword)
    ));

    let output = with(Some("secret")).output();
    assert!(QPdf::read(&output).is_err());
    assert_eq!(
        QPdf::read_encrypted(&output, "secret")
            .unwrap()
            .get_num_pages()
            .unwrap(),
        2
    );
}

#[test]
fn warns_about_a_signature() {
    let mut builder = photos();
    builder.catalog = "/AcroForm << /Fields [] /SigFlags 3 >>".into();
    let (_folder, input) = builder.save();
    let result = compress(&input, Compress::default());
    result.output();
    assert!(result.warnings[0].contains("signature"));
}

#[test]
fn a_max_result_is_smaller_than_a_light_one() {
    let (_folder, input) = photos().save();
    let [light, max] = [Preset::Light, Preset::Max].map(|preset| {
        let task = Compress {
            mode: preset.into(),
            ..Default::default()
        };
        fs::metadata(compress(&input, task).output()).unwrap().len()
    });
    assert!(max < light);
}

#[test]
fn refuses_other_files() {
    let folder = tempfile::tempdir().unwrap();
    let input = folder.path().join("fake.pdf");
    fs::write(&input, "This is not a PDF.").unwrap();
    let outcome = run(Compress::default(), &[&input]).outcome;
    assert!(
        matches!(outcome, Outcome::Failed(Error::InvalidInput(_))),
        "{outcome:?}"
    );
}

#[test]
fn a_damaged_file_does_not_crash() {
    let mut builder = Builder::new();
    let image = builder.stream(
        "/Type /XObject /Subtype /Image /Width 40 /Height 40 /BitsPerComponent 1 \
         /ImageMask true",
        &[0x55; 200],
    );
    let font = builder.object("<< /Type /Font /Subtype /TrueType /BaseFont /Arial >>");
    builder.page(
        "BT /F 9 Tf (text) Tj ET q 100 0 0 100 0 0 cm /Im Do Q",
        &format!("/Resources << /XObject << /Im {image} >> /Font << /F {font} >> >>"),
    );
    let (folder, input) = builder.save();
    let good = fs::read(&input).unwrap();
    for at in (0..good.len()).step_by(7) {
        let mut damaged = good.clone();
        if at % 2 == 0 {
            damaged[at] ^= 0x11;
        } else {
            damaged.truncate(at);
        }
        let path = folder.path().join(format!("{at}.pdf"));
        fs::write(&path, damaged).unwrap();
        let outcome = compress(&path, Compress::default()).outcome;
        assert!(!matches!(outcome, Outcome::Failed(Error::Crashed)), "{at}");
    }
}

#[test]
fn warns_about_damage_that_was_there_before() {
    let mut builder = photos();
    let broken = builder.stream("/Filter /FlateDecode", b"not compressed");
    builder.page("", &format!("/Metadata {broken}"));
    let (_folder, input) = builder.save();
    let result = compress(&input, Compress::default());
    result.outputs();
    assert!(
        result.warnings[0].contains("damaged"),
        "{:?}",
        result.warnings
    );
}

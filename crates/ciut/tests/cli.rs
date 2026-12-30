use std::{
    env,
    ffi::OsString,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use image::{DynamicImage, ImageDecoder, ImageFormat, RgbImage, codecs::jpeg::JpegDecoder};
use qpdf::{EncryptionParams, EncryptionParamsR6, QPdf};
use serde_json::Value;
use tempfile::TempDir;

/// A folder for the files, the configuration, and the log of one test.
struct Sandbox(TempDir);

impl Sandbox {
    fn new() -> Self {
        Self(TempDir::new().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn ciut(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ciut_with_stdin(&self, args: &[&str], input: &str) -> Output {
        let mut command = self.command(args);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // The program may end without reading it.
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);
        child.wait_with_output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let home = self.path("home");
        let mut command = Command::new(env!("CARGO_BIN_EXE_ciut"));
        command
            .args(args)
            .current_dir(self.0.path())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_STATE_HOME", home.join("state"))
            .env("APPDATA", home.join("config"))
            .env("LOCALAPPDATA", home.join("state"));
        command
    }

    fn config_file(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            "home/Library/Application Support/ciut/config.toml"
        } else {
            "home/config/ciut/config.toml"
        }
    }

    fn log(&self) -> String {
        let folder = if cfg!(target_os = "macos") {
            "home/Library/Logs/ciut"
        } else if cfg!(windows) {
            "home/state/ciut/logs"
        } else {
            "home/state/ciut"
        };
        fs::read_to_string(self.path(folder).join("ciut.log")).unwrap()
    }
}

/// A picture with some detail, so compression has something to remove.
fn picture() -> DynamicImage {
    RgbImage::from_fn(320, 200, |x, y| {
        let noise = (x * 7919 + y * 104_729) % 23;
        image::Rgb([
            (x * 255 / 320 + noise) as u8,
            (y * 255 / 200 + noise) as u8,
            ((x + y) % 200 + noise) as u8,
        ])
    })
    .into()
}

/// A JPG with an orientation and a color profile, like a photo from a phone.
fn jpg() -> Vec<u8> {
    let mut plain = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut plain, 98)
        .encode_image(&picture())
        .unwrap();
    let mut data = plain[..2].to_vec();
    for (kind, content) in [(0xe1, exif()), (0xe2, icc())] {
        data.extend([0xff, kind]);
        data.extend((content.len() as u16 + 2).to_be_bytes());
        data.extend(content);
    }
    data.extend(&plain[2..]);
    data
}

/// EXIF data with only an orientation: rotate by 90 degrees.
fn exif() -> Vec<u8> {
    let mut data = b"Exif\0\0MM\0*\0\0\0\x08\0\x01".to_vec();
    data.extend(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
    data
}

fn icc() -> Vec<u8> {
    [b"ICC_PROFILE\0\x01\x01".as_slice(), b"test profile"].concat()
}

fn png() -> Vec<u8> {
    let mut data = Cursor::new(Vec::new());
    picture().write_to(&mut data, ImageFormat::Png).unwrap();
    data.into_inner()
}

/// A PDF with empty pages. The rotation of each page is its number times 90 degrees.
fn pdf(pages: u32) -> Vec<u8> {
    let kids: Vec<String> = (1..=pages)
        .map(|page| format!("{} 0 R", page + 2))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /MediaBox [0 0 200 300] /Resources << >> /Count {pages} /Kids [{}] >>",
            kids.join(" ")
        ),
    ];
    objects.extend((1..=pages).map(|page| {
        let turn = page % 4 * 90;
        format!("<< /Type /Page /Parent 2 0 R /Rotate {turn} >>")
    }));
    let size = objects.len() + 1;
    let mut file = "%PDF-1.7\n".to_owned();
    let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for (index, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", file.len());
        file += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let start = file.len();
    file += &format!("{table}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
    file.into_bytes()
}

/// The same with a password.
fn locked_pdf(pages: u32, password: &str) -> Vec<u8> {
    let pdf = QPdf::read_from_memory(pdf(pages)).unwrap();
    let mut writer = pdf.writer();
    writer.encryption_params(EncryptionParams::R6(EncryptionParamsR6 {
        user_password: password.to_owned(),
        owner_password: password.to_owned(),
        allow_extract: true,
        ..Default::default()
    }));
    writer.write_to_memory().unwrap()
}

/// The rotation of each page, which identifies the pages of [`pdf`].
fn rotations(path: &Path, password: &str) -> Vec<i32> {
    let pdf = QPdf::read_encrypted(path, password).unwrap();
    let pages = pdf.get_pages().unwrap();
    let turn = |page: &qpdf::QPdfDictionary| {
        page.get("/Rotate")
            .map_or(0, |turn| turn.to_string().parse().unwrap())
    };
    pages.iter().map(turn).collect()
}

/// The folders with programs, except the ones that have `program`. Windows also finds the library
/// of OpenTUI with this variable, so it cannot be empty.
fn path_without(program: &str) -> OsString {
    let path = env::var_os("PATH").unwrap_or_default();
    let names = [program.to_owned(), format!("{program}.exe")];
    let folders = env::split_paths(&path)
        .filter(|folder| !names.iter().any(|name| folder.join(name).exists()));
    env::join_paths(folders).unwrap()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap()
}

fn size(path: &Path) -> u64 {
    fs::metadata(path).unwrap().len()
}

#[test]
fn prints_version() {
    let output = Sandbox::new().ciut(&["--version"]);
    assert_eq!(code(&output), 0);
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("ciut "));
}

#[test]
fn rejects_invalid_arguments_with_code_2() {
    let sandbox = Sandbox::new();
    for args in [
        &["--nope"][..],
        &["compress"],
        &["compress", "a.jpg", "--preset", "tiny"],
        &["compress", "a.jpg", "b.jpg", "-o", "c.jpg"],
        &["compress", "a.jpg", "-o", "c.jpg", "--in-place"],
        &["compress", "a.jpg", "--target", "small"],
        &["compress", "a.jpg", "--target", "1MB", "--lossless"],
        &["compress", "a.jpg", "--keep-smallest"],
    ] {
        assert_eq!(code(&sandbox.ciut(args)), 2, "{args:?}");
    }
}

#[test]
fn compresses_a_jpg_and_keeps_orientation_and_profile() {
    let sandbox = Sandbox::new();
    let input = sandbox.write("photo.JPG", &jpg());
    let output = sandbox.ciut(&["compress", "photo.JPG"]);
    assert_eq!(code(&output), 0, "{output:?}");
    assert_eq!(fs::read(&input).unwrap(), jpg());

    let result = sandbox.path("photo-compressed.JPG");
    assert!(size(&result) < size(&input));
    let data = fs::read(&result).unwrap();
    let mut decoder = JpegDecoder::new(Cursor::new(&data)).unwrap();
    assert_eq!(decoder.dimensions(), (320, 200));
    assert_eq!(
        decoder.orientation().unwrap(),
        image::metadata::Orientation::Rotate90
    );
    assert_eq!(decoder.icc_profile().unwrap().unwrap(), b"test profile");
    let result = DynamicImage::from_decoder(decoder).unwrap().to_rgb8();
    let picture = picture().to_rgb8();
    let difference: u64 = result
        .iter()
        .zip(picture.iter())
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    assert!(difference / (picture.len() as u64) < 12);
}

#[test]
fn stronger_presets_make_smaller_jpgs() {
    let sandbox = Sandbox::new();
    let input = sandbox.write("photo.jpg", &jpg());
    let sizes = ["light", "balanced", "max"].map(|preset| {
        let name = format!("{preset}.jpg");
        let output = sandbox.ciut(&["compress", "photo.jpg", "-p", preset, "-o", &name]);
        assert_eq!(code(&output), 0, "{output:?}");
        size(&sandbox.path(&name))
    });
    assert!(size(&input) > sizes[0] && sizes[0] > sizes[1] && sizes[1] > sizes[2]);
}

#[test]
fn compresses_a_png_without_loss() {
    let sandbox = Sandbox::new();
    let input = sandbox.write("chart.png", &png());
    let output = sandbox.ciut(&["compress", "chart.png", "--lossless", "--out", "small/new"]);
    assert_eq!(code(&output), 0, "{output:?}");
    let result = sandbox.path("small/new/chart-compressed.png");
    assert!(size(&result) < size(&input));
    let result = image::load_from_memory(&fs::read(result).unwrap()).unwrap();
    assert_eq!(result.to_rgb8(), picture().to_rgb8());
}

#[test]
fn compresses_to_a_target_size() {
    let sandbox = Sandbox::new();
    sandbox.write("photo.jpg", &jpg());
    let output = sandbox.ciut(&["compress", "photo.jpg", "--target", "9KB"]);
    assert_eq!(code(&output), 0, "{output:?}");
    assert!(size(&sandbox.path("photo-compressed.jpg")) <= 9000);

    let impossible = ["compress", "photo.jpg", "--target", "10B", "-o", "tiny.jpg"];
    let output = sandbox.ciut(&impossible);
    assert_eq!(code(&output), 4);
    assert!(!sandbox.path("tiny.jpg").exists());
    let output = sandbox.ciut(&[&impossible[..], &["--keep-smallest"]].concat());
    assert_eq!(code(&output), 0);
    assert!(sandbox.path("tiny.jpg").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("warning"));
}

#[test]
fn edits_images() {
    let sandbox = Sandbox::new();
    sandbox.write("photo.jpg", &jpg());
    // The picture has 320x200 pixels, and a viewer turns it to 200x320.
    for (args, name, size) in [
        (
            &["resize", "--to", "50%"][..],
            "photo-resized.jpg",
            (100, 160),
        ),
        (&["crop", "--to", "1:1"], "photo-cropped.jpg", (200, 200)),
        (&["rotate", "--by", "-90"], "photo-rotated.jpg", (320, 200)),
        (&["convert", "--to", "webp"], "photo.webp", (200, 320)),
        (
            &["resize", "--to", "x32", "-f", "png", "--strip"],
            "photo-edited.png",
            (20, 32),
        ),
        (&["strip"], "photo-no-metadata.jpg", (320, 200)),
    ] {
        let output = sandbox.ciut(&[args, &["photo.jpg"]].concat());
        assert_eq!(code(&output), 0, "{output:?}");
        let result = image::open(sandbox.path(name)).unwrap();
        assert_eq!((result.width(), result.height()), size, "{name}");
    }
    assert_eq!(fs::read(sandbox.path("photo.jpg")).unwrap(), jpg());
}

#[test]
fn image_commands_check_their_options_first() {
    let sandbox = Sandbox::new();
    for args in [
        &["resize", "a.jpg"][..],
        &["resize", "a.jpg", "--to", "0"],
        &["crop", "a.jpg", "--to", "16"],
        &["rotate", "a.jpg", "--by", "45"],
        &["resize", "a.jpg", "--to", "50%", "--format", "gif"],
        &["resize", "a.jpg", "--to", "50%", "-f", "png", "--in-place"],
    ] {
        assert_eq!(code(&sandbox.ciut(args)), 2, "{args:?}");
    }
    assert_eq!(code(&sandbox.ciut(&["strip", "a.pdf"])), 4);
}

#[test]
fn merges_splits_and_changes_pdfs() {
    let sandbox = Sandbox::new();
    sandbox.write("a.pdf", &pdf(3));
    sandbox.write("b.pdf", &pdf(1));
    let run = |args: &[&str]| {
        let output = sandbox.ciut(args);
        assert_eq!(code(&output), 0, "{output:?}");
        output
    };
    let pages = |name: &str| rotations(&sandbox.path(name), "");

    // The same file twice is a valid choice here.
    let output = run(&[
        "merge", "b.pdf", "a.pdf", "b.pdf", "-o", "all.pdf", "--json",
    ]);
    assert_eq!(json(&output)["files"][0]["inputs"][1], "a.pdf");
    assert_eq!(pages("all.pdf"), [90, 90, 180, 270, 90]);
    run(&["merge", "a.pdf", "b.pdf"]);
    assert_eq!(pages("a-merged.pdf"), [90, 180, 270, 90]);

    run(&["split", "a.pdf", "--every", "2", "--out", "parts"]);
    assert_eq!(pages("parts/a-pages-1-2.pdf"), [90, 180]);
    assert_eq!(pages("parts/a-page-3.pdf"), [270]);
    run(&["split", "a.pdf", "--pages", "2-", "-o", "end.pdf"]);
    assert_eq!(pages("end.pdf"), [180, 270]);
    let output = sandbox.ciut(&["split", "a.pdf", "--pages", "1,2", "-o", "no.pdf"]);
    assert_eq!(code(&output), 4);

    run(&["pages", "a.pdf", "--delete", "-2", "-o", "deleted.pdf"]);
    assert_eq!(pages("deleted.pdf"), [270]);
    run(&[
        "pages", "a.pdf", "--keep", "3,1", "--rotate", "90:1", "-o", "kept.pdf",
    ]);
    assert_eq!(pages("kept.pdf"), [270, 180]);
    assert_eq!(fs::read(sandbox.path("a.pdf")).unwrap(), pdf(3));
    run(&["pages", "a.pdf", "--rotate", "-90", "--in-place"]);
    assert_eq!(pages("a.pdf"), [0, 90, 180]);
}

#[test]
fn converts_between_images_and_pdf() {
    let sandbox = Sandbox::new();
    sandbox.write("one.jpg", &jpg());
    sandbox.write("two.png", &png());
    let run = |args: &[&str]| code(&sandbox.ciut(&[&["convert"], args].concat()));

    let images = ["one.jpg", "two.png", "--to", "pdf"];
    assert_eq!(
        run(&[&images[..], &["--orientation", "landscape"]].concat()),
        0
    );
    assert_eq!(rotations(&sandbox.path("one.pdf"), "").len(), 2);
    assert_eq!(
        run(&[&images[..], &["-o", "two.pdf", "--margin", "10"]].concat()),
        0
    );
    assert_eq!(run(&[&images[..], &["--margin", "200"]].concat()), 4);

    assert_eq!(run(&["one.pdf", "--to", "jpg", "--dpi", "72"]), 0);
    for page in ["one-page-1.jpg", "one-page-2.jpg"] {
        let page = image::open(sandbox.path(page)).unwrap();
        assert_eq!((page.width(), page.height()), (842, 595));
    }
    let png = ["one.pdf", "--to", "png", "-o", "page.png"];
    assert_eq!(run(&png), 4);
    assert_eq!(run(&[&png[..], &["--pages", "2"]].concat()), 0);
    assert!(image::open(sandbox.path("page.png")).is_ok());

    sandbox.write("locked.pdf", &locked_pdf(1, "secret"));
    let args = ["convert", "locked.pdf", "--to", "png", "--password-stdin"];
    assert_eq!(code(&sandbox.ciut_with_stdin(&args, "secret")), 0);

    // Options that would do nothing are an error.
    for args in [
        &["one.pdf", "--to", "webp"][..],
        &["one.pdf", "--to", "pdf"],
        &["one.pdf", "--to", "png", "--margin", "1"],
        &["one.pdf", "--to", "png", "--lossless"],
        &["one.jpg", "--to", "png", "--dpi", "72"],
        &["one.jpg", "--to", "pdf", "--pages", "1"],
        &["one.jpg", "--to", "pdf", "--preset", "max"],
    ] {
        assert_eq!(run(args), 4, "{args:?}");
    }
    assert_eq!(run(&["one.jpg", "--to", "pdf", "--paper", "b5"]), 2);
}

#[test]
fn pdf_commands_check_their_options_first() {
    let sandbox = Sandbox::new();
    for args in [
        &["merge", "a.pdf"][..],
        &["split", "a.pdf"],
        &["split", "a.pdf", "--every", "0"],
        &["split", "a.pdf", "--every", "1", "--pages", "1"],
        &["pages", "a.pdf"],
        &["pages", "a.pdf", "--delete", "0"],
        &["pages", "a.pdf", "--delete", "1", "--keep", "2"],
        &["pages", "a.pdf", "--rotate", "45"],
        &["compress", "a.pdf", "--dpi", "100", "--lossless"],
        &["compress", "a.pdf", "--password", "secret"],
    ] {
        assert_eq!(code(&sandbox.ciut(args)), 2, "{args:?}");
    }
    sandbox.write("a.pdf", &pdf(1));
    sandbox.write("a.jpg", &jpg());
    for args in [["a.pdf", "--dpi", "5"], ["a.jpg", "--dpi", "100"]] {
        let output = sandbox.ciut(&[&["compress"], &args[..]].concat());
        assert_eq!(code(&output), 4, "{args:?}");
    }
}

#[test]
fn reads_passwords_only_from_stdin() {
    let sandbox = Sandbox::new();
    sandbox.write("a.pdf", &locked_pdf(1, "first secret"));
    sandbox.write("b.pdf", &pdf(2));
    sandbox.write("c.pdf", &locked_pdf(3, "other secret"));
    let run = |args: &[&str], input: &str| {
        let output = sandbox.ciut_with_stdin(args, input);
        let text = [output.stdout.clone(), output.stderr.clone()].concat();
        assert!(!String::from_utf8_lossy(&text).contains("secret"));
        output
    };

    let merge = ["merge", "a.pdf", "b.pdf", "c.pdf", "--password-stdin"];
    let output = run(&merge, "first secret\r\nother secret\n");
    assert_eq!(code(&output), 0, "{output:?}");
    // The result keeps the password of the first file.
    let result = rotations(&sandbox.path("a-merged.pdf"), "first secret");
    assert_eq!(result.len(), 6);

    let error = |args: &[&str], input: &str| {
        let output = run(args, input);
        assert_eq!(code(&output), 4, "{output:?}");
        json(&output)["files"][0]["error"]["code"].clone()
    };
    let compress = ["compress", "a.pdf", "--json", "--password-stdin"];
    assert_eq!(error(&compress, "wrong secret"), "wrong_password");
    assert_eq!(error(&compress, ""), "password_required");
    assert_eq!(error(&compress[..3], "first secret"), "password_required");
    assert!(!sandbox.log().contains("secret"));
}

#[test]
fn locks_and_unlocks_pdfs() {
    let sandbox = Sandbox::new();
    sandbox.write("a.pdf", &pdf(3));
    let run = |args: &[&str], input: &str| {
        let args = [args, &["--password-stdin"]].concat();
        code(&sandbox.ciut_with_stdin(&args, input))
    };
    let lock = ["lock", "a.pdf", "--no-print", "--owner-password"];
    assert_eq!(run(&lock, "one\ntwo\n"), 0);
    let locked = sandbox.path("a-protected.pdf");
    assert_eq!(rotations(&locked, "one"), [90, 180, 270]);
    assert!(QPdf::read(&locked).is_err());

    // The new password comes first, then the present one.
    let change = ["lock", "a-protected.pdf", "--in-place"];
    assert_eq!(run(&change, "three\n"), 4);
    assert_eq!(run(&change, "three\nwrong\n"), 4);
    assert_eq!(run(&change, "three\none\n"), 0);
    assert_eq!(rotations(&locked, "three").len(), 3);

    assert_eq!(run(&["unlock", "a-protected.pdf"], "one"), 4);
    assert_eq!(run(&["unlock", "a-protected.pdf"], "three"), 0);
    let unlocked = sandbox.path("a-protected-unlocked.pdf");
    assert!(!QPdf::read(unlocked).unwrap().is_encrypted());
    assert_eq!(run(&["unlock", "a.pdf"], "three"), 4);

    assert_eq!(run(&["lock", "a.pdf"], ""), 2);
    assert_eq!(run(&["lock", "a.pdf"], "\n"), 2);
    assert_eq!(code(&sandbox.ciut_with_stdin(&["lock", "a.pdf"], "one")), 2);
}

#[test]
fn shows_changes_and_removes_pdf_metadata() {
    let sandbox = Sandbox::new();
    sandbox.write("a.pdf", &pdf(1));
    let show = |name: &str| {
        let output = sandbox.ciut(&["metadata", name, "--json"]);
        assert_eq!(code(&output), 0, "{output:?}");
        json(&output)["files"][0]["metadata"].clone()
    };
    assert_eq!(show("a.pdf"), serde_json::json!({}));
    let change = [
        "metadata",
        "a.pdf",
        "--title",
        "My\u{1b}[2J book",
        "--in-place",
    ];
    assert_eq!(code(&sandbox.ciut(&change)), 0);
    assert_eq!(show("a.pdf")["title"], "My\u{1b}[2J book");
    let output = sandbox.ciut(&["metadata", "a.pdf", "missing.pdf"]);
    assert_eq!(code(&output), 1);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("title:    My\u{fffd}[2J book"), "{text}");

    assert_eq!(code(&sandbox.ciut(&["strip", "a.pdf", "-o", "b.pdf"])), 0);
    assert_eq!(show("b.pdf"), serde_json::json!({}));
    for args in [["-o", "c.pdf"].as_slice(), &["--in-place"]] {
        let args = [&["metadata", "a.pdf"], args].concat();
        assert_eq!(code(&sandbox.ciut(&args)), 2);
    }
}

#[test]
fn replaces_the_original_only_with_in_place() {
    let sandbox = Sandbox::new();
    let input = sandbox.write("photo.jpg", &jpg());
    let output = sandbox.ciut(&["compress", "photo.jpg", "./photo.jpg", "--in-place"]);
    assert_eq!(code(&output), 0, "{output:?}");
    assert!(size(&input) < jpg().len() as u64);
    assert!(!sandbox.path("photo-compressed.jpg").exists());
}

#[test]
fn reports_each_file_as_json() {
    let sandbox = Sandbox::new();
    sandbox.write("photo.jpg", &jpg());
    sandbox.write("fake.jpg", b"not an image");
    sandbox.write("half.jpg", &jpg()[..5000]);
    sandbox.write("half.png", &png()[..5000]);
    let output = sandbox.ciut(&[
        "compress",
        "photo.jpg",
        "fake.jpg",
        "half.jpg",
        "half.png",
        "gone.jpg",
        "notes.txt",
        "--json",
    ]);
    assert_eq!(code(&output), 1);
    let files = json(&output)["files"].clone();
    assert_eq!(files[0]["status"], "done");
    let bytes = files[0]["outputs"][0]["bytes"].as_u64().unwrap();
    assert_eq!(bytes, size(&sandbox.path("photo-compressed.jpg")));
    let codes: Vec<_> = (1..6).map(|i| files[i]["error"]["code"].clone()).collect();
    assert_eq!(
        codes,
        [
            "unsupported",
            "invalid_input",
            "invalid_input",
            "io",
            "unsupported"
        ]
    );
    // The home folder, the four inputs, and one result. No temporary files.
    assert_eq!(fs::read_dir(sandbox.0.path()).unwrap().count(), 6);
}

#[test]
fn fails_with_code_4_if_nothing_worked() {
    let output = Sandbox::new().ciut(&["compress", "gone.jpg"]);
    assert_eq!(code(&output), 4);
}

#[test]
fn keeps_the_original_if_the_result_is_not_smaller() {
    let sandbox = Sandbox::new();
    sandbox.write("chart.png", &png());
    sandbox.ciut(&["compress", "chart.png", "-o", "small.png"]);
    let output = sandbox.ciut(&["compress", "small.png", "--json"]);
    assert_eq!(code(&output), 0);
    assert_eq!(json(&output)["files"][0]["status"], "not_smaller");
    assert!(!sandbox.path("small-compressed.png").exists());
}

#[test]
fn arguments_win_over_the_configuration() {
    let sandbox = Sandbox::new();
    sandbox.write("photo.jpg", &jpg());
    let folder = sandbox.path("configured");
    let config = format!("output_dir = '{}'\npreset = 'max'\n", folder.display());
    sandbox.write(sandbox.config_file(), config.as_bytes());

    assert_eq!(code(&sandbox.ciut(&["compress", "photo.jpg"])), 0);
    let configured = folder.join("photo-compressed.jpg");
    let args = ["compress", "photo.jpg", "-p", "light", "-o", "light.jpg"];
    assert_eq!(code(&sandbox.ciut(&args)), 0);
    assert!(size(&configured) < size(&sandbox.path("light.jpg")));
}

#[test]
fn names_the_wrong_line_of_the_configuration() {
    let sandbox = Sandbox::new();
    sandbox.write(sandbox.config_file(), b"jobs = 2\npreset = 'tiny'\n");
    let output = sandbox.ciut(&["compress", "photo.jpg"]);
    assert_eq!(code(&output), 2);
    assert!(String::from_utf8_lossy(&output.stderr).contains("line 2"));
}

#[test]
fn log_has_no_file_names() {
    let sandbox = Sandbox::new();
    sandbox.write("secret.jpg", &jpg());
    sandbox.ciut(&["compress", "secret.jpg", "missing-secret.jpg"]);
    let log = sandbox.log();
    assert!(log.contains("job action=compress result=done input_bytes="));
    assert!(log.contains("result=failed error=io"));
    assert!(!log.contains("secret"), "{log}");
}

#[test]
fn doctor_works_with_an_invalid_configuration() {
    let sandbox = Sandbox::new();
    sandbox.write(sandbox.config_file(), b"typo = 1");
    let output = sandbox.ciut(&["doctor", "--json"]);
    assert_eq!(code(&output), 0);
    let result = json(&output);
    assert_eq!(result["config_valid"], false);
    assert_eq!(result["tools"].as_array().unwrap().len(), 3);
}

#[test]
fn report_has_errors_but_no_names() {
    let sandbox = Sandbox::new();
    sandbox.ciut(&["compress", "secret.jpg"]);
    let output = sandbox.ciut(&["doctor", "--report"]);
    assert_eq!(code(&output), 0);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("result=failed error=io"), "{text}");
    assert!(!text.contains("secret"), "{text}");
    // Without a terminal, nothing is saved.
    assert_eq!(fs::read_dir(sandbox.0.path()).unwrap().count(), 1);
}

#[test]
fn download_checks_its_options_first() {
    let sandbox = Sandbox::new();
    let url = "https://example.com/video";
    for args in [
        &["ftp://example.com/video"][..],
        &["--", "--exec=calc"],
        &[url, "--quality", "big"],
        &[url, "--audio-only", "--format", "mkv"],
        &[url, "--format", "mp3", "--quality", "720p"],
        &[url, "-o", "video.mkv", "--format", "mp4"],
        &[url, "-o", "video.mp4", "--subs", "en"],
        &[url, "--items", "3-1"],
        &[url, "--compress=tiny"],
    ] {
        let args = [&["download"], args].concat();
        assert_eq!(code(&sandbox.ciut(&args)), 2, "{args:?}");
    }
}

#[test]
fn download_explains_a_missing_program() {
    let sandbox = Sandbox::new();
    let path = path_without("yt-dlp");
    let url = "https://example.com/secret";
    for info in [&[][..], &["--info"]] {
        let args = [&["download", url], info].concat();
        let output = sandbox.command(&args).env("PATH", &path).output().unwrap();
        assert_eq!(code(&output), 3, "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("To install it"));
    }
    assert!(!sandbox.log().contains("secret"));
}

#[test]
fn video_commands_check_their_options_first() {
    let sandbox = Sandbox::new();
    sandbox.write("a.mp4", b"not a video");
    for args in [
        &["trim", "a.mp4"][..],
        &["trim", "a.mp4", "--from", "1:99"],
        &["audio", "a.mp4", "--format", "wav"],
        &["audio", "a.mp4", "--bitrate", "9000k"],
        &["gif", "a.mp4", "--fps", "fast"],
        &["convert", "a.mp4"],
        &["convert", "a.mp4", "--to", "doc"],
    ] {
        assert_eq!(code(&sandbox.ciut(args)), 2, "{args:?}");
    }
}

#[test]
fn video_commands_explain_a_missing_ffmpeg() {
    let sandbox = Sandbox::new();
    sandbox.write("a.mp4", b"not a video");
    for args in [
        &["trim", "a.mp4", "--to", "5"][..],
        &["audio", "a.mp4"],
        &["gif", "a.mp4"],
        &["compress", "a.mp4", "--codec", "h265"],
        &["convert", "a.mp4", "--to", "webm"],
    ] {
        let output = sandbox
            .command(args)
            .env("PATH", path_without("ffprobe"))
            .output()
            .unwrap();
        assert_eq!(code(&output), 3, "{args:?}");
        let message = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(message.contains("FFmpeg is not installed"), "{message}");
    }
}

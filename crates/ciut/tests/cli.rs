use std::{
    env,
    ffi::OsString,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use image::{DynamicImage, ImageDecoder, ImageFormat, RgbImage, codecs::jpeg::JpegDecoder};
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

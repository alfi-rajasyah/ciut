use std::{fs, path::PathBuf};

use ciut_core::{
    Destination, Error,
    pdf::{EditMetadata, Metadata, Password, StripMetadata},
};
use qpdf::QPdf;
use tempfile::TempDir;

use super::{Builder, open, run_job};

const XMP: &[u8] = b"<x:xmpmeta><pdfaid:part>2</pdfaid:part>Old title</x:xmpmeta>";

fn document() -> (TempDir, PathBuf) {
    let mut builder = Builder::new();
    let xmp = builder.stream("/Type /Metadata /Subtype /XML", XMP);
    let page_xmp = builder.stream("/Type /Metadata /Subtype /XML", b"Secret place");
    builder.page("% page", &format!("/Metadata {page_xmp}"));
    let info = builder.object(
        "<< /Title (Old title) /Author (Someone) /Producer (Tool) \
         /CreationDate (D:20240131093000+07'00') >>",
    );
    builder.catalog = format!("/Metadata {xmp}");
    builder.trailer = format!("/Info {info} /ID [<4141414141414141> <4242424242424242>]");
    builder.save()
}

fn read(path: &std::path::Path) -> Metadata {
    Metadata::read(path, None).unwrap()
}

#[test]
fn shows_metadata() {
    let (_folder, input) = document();
    assert_eq!(
        read(&input),
        Metadata {
            title: Some("Old title".into()),
            author: Some("Someone".into()),
            producer: Some("Tool".into()),
            created: Some("2024-01-31 09:30 +07:00".into()),
            ..Metadata::default()
        }
    );
}

#[test]
fn edits_metadata() {
    let (_folder, input) = document();
    let task = EditMetadata {
        title: Some("Größe 字".into()),
        author: Some(String::new()),
        keywords: Some("a, b".into()),
        ..EditMetadata::default()
    };
    let result = run_job(task.job(input, Destination::BesideInput));
    assert!(result.warnings[0].contains("PDF/A"));
    let after = read(&result.output());
    assert_eq!(after.title.as_deref(), Some("Größe 字"));
    assert_eq!(after.author, None);
    assert_eq!(after.keywords.as_deref(), Some("a, b"));
    assert_eq!(after.producer.as_deref(), Some("Tool"));
    assert!(after.modified.unwrap().ends_with("UTC"));
    assert!(!open(&result.output()).get_root().unwrap().has("/Metadata"));
}

#[test]
fn removes_metadata() {
    let (_folder, input) = document();
    let result = run_job(StripMetadata::default().job(input, Destination::BesideInput));
    let output = result.output();
    assert_eq!(output.file_name().unwrap(), "input-stripped.pdf");
    assert_eq!(read(&output), Metadata::default());
    let pdf = open(&output);
    assert!(!pdf.get_page(0).unwrap().has("/Metadata"));
    let bytes = fs::read(&output).unwrap();
    for old in [&b"Old title"[..], b"Secret", b"4141414141414141"] {
        assert!(!bytes.windows(old.len()).any(|text| text == old));
    }
}

#[test]
fn works_on_a_file_without_metadata_and_with_a_password() {
    let mut builder = Builder::new();
    builder.page("", "");
    let (_folder, input) = builder.save_encrypted("secret");
    assert!(matches!(
        Metadata::read(&input, None),
        Err(Error::PasswordRequired)
    ));
    let password = Some(Password::new("secret"));
    let edit = EditMetadata {
        title: Some("New".into()),
        password: password.clone(),
        ..EditMetadata::default()
    };
    let output = run_job(edit.job(input, Destination::BesideInput)).output();
    let after = Metadata::read(&output, password.as_ref()).unwrap();
    assert_eq!(after.title.as_deref(), Some("New"));

    let strip = StripMetadata {
        password: password.clone(),
    };
    let output = run_job(strip.job(output, Destination::BesideInput)).output();
    assert!(QPdf::read(&output).is_err());
    let after = Metadata::read(&output, password.as_ref()).unwrap();
    assert_eq!(after, Metadata::default());
}

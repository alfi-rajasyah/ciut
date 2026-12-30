//! Tests of the PDF engine. All files are made here, so no document is needed.

mod compress;
mod images;
mod metadata;
mod pages;
mod protect;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::channel,
};

use ciut_core::{Destination, EventKind, Job, Outcome, Queue, Task};
use qpdf::{
    EncryptionParams, EncryptionParamsR6, QPdf, QPdfDictionary, QPdfStream, StreamDecodeLevel,
};
use tempfile::TempDir;

struct Finished {
    outcome: Outcome,
    warnings: Vec<String>,
}

impl Finished {
    fn outputs(&self) -> Vec<PathBuf> {
        match &self.outcome {
            Outcome::Done(report) => report.outputs.iter().map(|o| o.path.clone()).collect(),
            other => panic!("expected a result, got {other:?}"),
        }
    }

    fn output(&self) -> PathBuf {
        let mut outputs = self.outputs();
        assert_eq!(outputs.len(), 1);
        outputs.remove(0)
    }
}

fn run(task: impl Task, inputs: &[&Path]) -> Finished {
    let inputs = inputs.iter().map(|path| path.to_path_buf()).collect();
    run_job(Job::new(task, inputs, Destination::BesideInput))
}

fn run_job(job: Job) -> Finished {
    let (sender, events) = channel();
    let queue = Queue::new(1.try_into().unwrap(), move |event| {
        let _ = sender.send(event.kind);
    });
    queue.submit(job);
    let mut warnings = Vec::new();
    loop {
        match events.recv().unwrap() {
            EventKind::Warning(text) => warnings.push(text),
            EventKind::Finished(outcome) => return Finished { outcome, warnings },
            _ => {}
        }
    }
}

/// Opens a result and checks it like `qpdf --check`.
fn open(path: &Path) -> QPdf {
    let pdf = QPdf::read(path).unwrap();
    pdf.check_pdf().unwrap();
    assert!(!pdf.more_warnings());
    pdf
}

fn content(page: &QPdfDictionary) -> String {
    String::from_utf8(page.get_page_content_data().unwrap().to_vec()).unwrap()
}

fn contents(pdf: &QPdf) -> Vec<String> {
    let pages = pdf.get_pages().unwrap();
    pages
        .iter()
        .map(|page| content(page).trim().to_owned())
        .collect()
}

/// A PDF in the making, written as text.
struct Builder {
    folder: TempDir,
    objects: Vec<Vec<u8>>,
    pages: Vec<String>,
    /// More entries of the catalog.
    catalog: String,
    /// More entries of the trailer.
    trailer: String,
}

impl Builder {
    fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            // The catalog and the page tree come last, but have the first numbers.
            objects: vec![Vec::new(), Vec::new()],
            pages: Vec::new(),
            catalog: String::new(),
            trailer: String::new(),
        }
    }

    /// Adds an object and returns its reference, such as `7 0 R`.
    fn object(&mut self, text: impl Into<Vec<u8>>) -> String {
        self.objects.push(text.into());
        format!("{} 0 R", self.objects.len())
    }

    fn stream(&mut self, entries: &str, data: &[u8]) -> String {
        let mut text = format!("<< {entries} /Length {} >>\nstream\n", data.len()).into_bytes();
        text.extend_from_slice(data);
        text.extend_from_slice(b"\nendstream");
        self.object(text)
    }

    /// Adds a page of 200 × 300 points with more `entries`, and returns its reference.
    fn page(&mut self, content: &str, entries: &str) -> String {
        let content = self.stream("", content.as_bytes());
        let page = self.object(format!(
            "<< /Type /Page /Parent 2 0 R /Contents {content} {entries} >>"
        ));
        self.pages.push(page.clone());
        page
    }

    fn save(mut self) -> (TempDir, PathBuf) {
        self.objects[0] =
            format!("<< /Type /Catalog /Pages 2 0 R {} >>", self.catalog).into_bytes();
        self.objects[1] = format!(
            "<< /Type /Pages /MediaBox [0 0 200 300] /Resources << >> /Count {} /Kids [{}] >>",
            self.pages.len(),
            self.pages.join(" ")
        )
        .into_bytes();
        let mut file = b"%PDF-1.7\n".to_vec();
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", self.objects.len() + 1);
        for (at, object) in self.objects.iter().enumerate() {
            table += &format!("{:010} 00000 n \n", file.len());
            file.extend(format!("{} 0 obj\n", at + 1).bytes());
            file.extend_from_slice(object);
            file.extend_from_slice(b"\nendobj\n");
        }
        let start = file.len();
        let size = self.objects.len() + 1;
        file.extend(table.bytes());
        file.extend(
            format!(
                "trailer\n<< /Size {size} /Root 1 0 R {} >>\nstartxref\n{start}\n%%EOF\n",
                self.trailer
            )
            .bytes(),
        );
        let path = self.folder.path().join("input.pdf");
        fs::write(&path, file).unwrap();
        (self.folder, path)
    }

    fn save_encrypted(self, password: &str) -> (TempDir, PathBuf) {
        let (folder, path) = self.save();
        let pdf = QPdf::read(&path).unwrap();
        let params = EncryptionParamsR6 {
            user_password: password.into(),
            owner_password: "owner".into(),
            allow_extract: true,
            ..Default::default()
        };
        let mut writer = pdf.writer();
        writer.encryption_params(EncryptionParams::R6(params));
        let bytes = writer.write_to_memory().unwrap();
        // Windows cannot replace the file while qpdf has it open.
        drop(writer);
        drop(pdf);
        fs::write(&path, bytes).unwrap();
        (folder, path)
    }
}

/// The first image on a page.
fn image(page: &QPdfDictionary) -> QPdfStream {
    let resources: QPdfDictionary = page.get("/Resources").unwrap().into();
    let images: QPdfDictionary = resources.get("/XObject").unwrap().into();
    images.get(&images.keys()[0]).unwrap().into()
}

fn raw_len(stream: &QPdfStream) -> usize {
    stream.get_data(StreamDecodeLevel::None).unwrap().len()
}

fn files_in(folder: &Path) -> usize {
    fs::read_dir(folder).unwrap().count()
}

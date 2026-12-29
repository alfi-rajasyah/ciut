use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use qpdf::{QPdf, QPdfDictionary, QPdfObjectLike, QPdfObjectType as Type, StreamDecodeLevel};

use super::{
    Password,
    document::{error, is_clean, objects, open, verify, warn_about, write, writer},
    object::{as_dict, as_stream, dict, filters, stream},
};
use crate::{Context, Destination, Error, Job, OutputFile, Result, Task, image::jpeg};

/// What a PDF says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    /// The program that made the original document.
    pub creator: Option<String>,
    /// The program that made the PDF.
    pub producer: Option<String>,
    /// Such as `2024-01-31 09:30 +07:00`.
    pub created: Option<String>,
    pub modified: Option<String>,
}

impl Metadata {
    /// Reads the metadata without a job. This is fast, also for a large file.
    pub fn read(path: &Path, password: Option<&Password>) -> Result<Self> {
        let pdf = open(path, password)?;
        let info = pdf
            .get_trailer()
            .and_then(|trailer| dict(&trailer, "/Info"));
        let text = |key: &str| {
            let value = info.as_ref()?.get(key)?;
            (value.get_type() == Type::String)
                .then(|| value.as_string())
                .filter(|text| !text.is_empty())
        };
        let date = |key| text(key).map(|date| read_date(&date).unwrap_or(date));
        Ok(Self {
            title: text("/Title"),
            author: text("/Author"),
            subject: text("/Subject"),
            keywords: text("/Keywords"),
            creator: text("/Creator"),
            producer: text("/Producer"),
            created: date("/CreationDate"),
            modified: date("/ModDate"),
        })
    }
}

/// Reads a date such as `D:20240131093000+07'00'`. Everything after the year is optional.
fn read_date(text: &str) -> Option<String> {
    let text = text.strip_prefix("D:").unwrap_or(text);
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (numbers, zone) = text.split_at(digits);
    let mut date = numbers.get(..4)?.to_owned();
    for (range, separator) in [(4..6, "-"), (6..8, "-"), (8..10, " "), (10..12, ":")] {
        let Some(part) = numbers.get(range.clone()) else {
            // An hour alone is not a time.
            if range.start == 10 {
                date.truncate(10);
            }
            return Some(date);
        };
        date.push_str(separator);
        date.push_str(part);
    }
    let zone: String = zone.chars().filter(|c| *c != '\'').collect();
    match (zone.get(..1), zone.get(1..3), zone.get(3..5)) {
        (Some("Z"), ..) => date.push_str(" UTC"),
        (Some(sign @ ("+" | "-")), Some(hours), minutes) => {
            date.push_str(&format!(" {sign}{hours}:{}", minutes.unwrap_or("00")));
        }
        _ => {}
    }
    Some(date)
}

/// Changes the metadata. `None` keeps a value, and an empty text removes it.
#[derive(Clone, Debug, Default)]
pub struct EditMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    /// Needed only if the PDF does not open without one. The result keeps the password.
    pub password: Option<Password>,
}

impl EditMetadata {
    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination)
    }

    fn apply(&self, pdf: &QPdf) -> Result<()> {
        let trailer = trailer(pdf)?;
        let info = dict(&trailer, "/Info").unwrap_or_else(|| {
            let info: QPdfDictionary = pdf.new_dictionary().into_indirect().into();
            trailer.set("/Info", &info);
            info
        });
        for (key, value) in [
            ("/Title", &self.title),
            ("/Author", &self.author),
            ("/Subject", &self.subject),
            ("/Keywords", &self.keywords),
        ] {
            match value.as_ref().map(|value| value.replace('\0', "")) {
                None => {}
                Some(value) if value.is_empty() => info.remove(key),
                Some(value) => info.set(key, pdf.new_utf8_string(&value)),
            }
        }
        let now = humantime::format_rfc3339_seconds(SystemTime::now()).to_string();
        let now: String = now.chars().filter(char::is_ascii_digit).collect();
        info.set("/ModDate", pdf.new_string(&format!("D:{now}Z")));
        // This holds a second copy of the old values, which many programs prefer.
        if let Some(root) = pdf.get_root() {
            root.remove("/Metadata");
        }
        Ok(())
    }
}

impl Task for EditMetadata {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        rewrite(cx, "edited", self.password.as_ref(), |pdf| self.apply(pdf))
    }
}

/// Removes everything a PDF says about itself: title, author, programs, dates, and the data in
/// its images, such as the place where a photo was taken.
#[derive(Clone, Debug, Default)]
pub struct StripMetadata {
    /// Needed only if the PDF does not open without one. The result keeps the password.
    pub password: Option<Password>,
}

impl StripMetadata {
    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination)
    }
}

impl Task for StripMetadata {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        rewrite(cx, "stripped", self.password.as_ref(), |pdf| strip(cx, pdf))
    }
}

fn strip(cx: &Context<'_>, pdf: &QPdf) -> Result<()> {
    let mut is_complete = true;
    let trailer = trailer(pdf)?;
    trailer.remove("/Info");
    if !pdf.is_encrypted() {
        // It connects versions of a document. The writer makes a new one. Encryption needs it.
        trailer.remove("/ID");
    }
    for (_, object) in objects(pdf) {
        let stream = as_stream(object.clone());
        let dictionary = match &stream {
            Some(stream) => Some(stream.get_dictionary()),
            None => as_dict(object),
        };
        let Some(dictionary) = dictionary else {
            continue;
        };
        for key in ["/Metadata", "/PieceInfo", "/LastModified"] {
            dictionary.remove(key);
        }
        let Some(stream) = stream.filter(|_| filters(&dictionary) == ["/DCTDecode"]) else {
            continue;
        };
        let data = stream.get_data(StreamDecodeLevel::None).map_err(error)?;
        match jpeg::strip(&data) {
            Ok(stripped) if stripped.len() < data.len() => {
                let params = dictionary
                    .get("/DecodeParms")
                    .unwrap_or_else(|| pdf.new_null());
                stream.replace_data(stripped, pdf.new_name("/DCTDecode"), params);
            }
            Ok(_) => {}
            Err(_) => is_complete = false,
        }
    }
    if !is_complete {
        cx.warn("A damaged image in the PDF may still have metadata.");
    }
    Ok(())
}

fn trailer(pdf: &QPdf) -> Result<QPdfDictionary> {
    pdf.get_trailer()
        .ok_or_else(|| Error::InvalidInput("the PDF has no trailer".into()))
}

fn rewrite(
    cx: &Context<'_>,
    suffix: &str,
    password: Option<&Password>,
    change: impl FnOnce(&QPdf) -> Result<()>,
) -> Result<Vec<OutputFile>> {
    let input = cx.input()?;
    let output = cx.create(suffix, "pdf")?;
    let pdf = open(input, password)?;
    warn_about(cx, &pdf);
    if is_archive(&pdf) {
        cx.warn("The result is no longer marked as PDF/A.");
    }
    let pages = pdf.get_num_pages().map_err(error)? as usize;
    change(&pdf)?;
    cx.progress(0.3);
    let output = write(cx, &writer(&pdf), output)?;
    cx.progress(0.7);
    verify(cx, &output, password, pages, || {
        open(input, password).is_ok_and(|input| is_clean(&input))
    })?;
    cx.progress(1.0);
    Ok(vec![output])
}

/// PDF/A files say so in the metadata.
fn is_archive(pdf: &QPdf) -> bool {
    let metadata = pdf.get_root().and_then(|root| stream(&root, "/Metadata"));
    metadata
        .and_then(|stream| stream.get_data(StreamDecodeLevel::Generalized).ok())
        .is_some_and(|data| data.windows(7).any(|text| text == b"pdfaid:"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates() {
        for (text, expected) in [
            ("D:20240131093015+07'00'", "2024-01-31 09:30 +07:00"),
            ("D:20240131093015-03'30", "2024-01-31 09:30 -03:30"),
            ("D:20240131093015Z", "2024-01-31 09:30 UTC"),
            ("20240131093015", "2024-01-31 09:30"),
            ("D:2024013109", "2024-01-31"),
            ("D:2024", "2024"),
        ] {
            assert_eq!(read_date(text).as_deref(), Some(expected));
        }
        assert_eq!(read_date("yesterday"), None);
    }
}

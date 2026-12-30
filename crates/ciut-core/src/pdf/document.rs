use std::{collections::HashSet, fmt, path::Path};

use qpdf::{
    ObjectStreamMode, QPdf, QPdfArray, QPdfError, QPdfErrorCode, QPdfObject, QPdfObjectLike,
    QPdfObjectType as Type, QPdfStream, QPdfWriter, StreamDecodeLevel,
};

use super::object::{as_stream, dict, integer, name};
use crate::{Context, Error, OutputFile, Result};

/// A password. It never shows up in debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(..)")
    }
}

pub(super) fn error(error: QPdfError) -> Error {
    match error.error_code() {
        QPdfErrorCode::InvalidPassword => Error::WrongPassword,
        QPdfErrorCode::Unsupported => Error::Unsupported,
        QPdfErrorCode::DamagedPdf | QPdfErrorCode::PagesError | QPdfErrorCode::ObjectError => {
            Error::InvalidInput(error.description().unwrap_or("not a PDF file").to_owned())
        }
        _ => Error::Failed(error.description().unwrap_or("qpdf failed").to_owned()),
    }
}

pub(super) fn open(path: &Path, password: Option<&Password>) -> Result<QPdf> {
    let result = match password {
        Some(password) => QPdf::read_encrypted(path, password.as_str()),
        None => QPdf::read(path),
    };
    check_open(result, password)
}

/// Whether the file only opens with a password, so that a user interface can ask for it.
pub fn needs_password(path: &Path) -> Result<bool> {
    match open(path, None) {
        Ok(_) => Ok(false),
        Err(Error::PasswordRequired) => Ok(true),
        Err(error) => Err(error),
    }
}

/// Whether the file has a password. It may still open without one, but then has limits on printing
/// or copying that only the owner password lifts.
pub fn has_password(path: &Path) -> Result<bool> {
    match open(path, None) {
        Ok(pdf) => Ok(pdf.is_encrypted()),
        Err(Error::PasswordRequired) => Ok(true),
        Err(error) => Err(error),
    }
}

fn check_open(result: qpdf::Result<QPdf>, password: Option<&Password>) -> Result<QPdf> {
    let pdf = result.map_err(|e| match error(e) {
        Error::WrongPassword if password.is_none() => Error::PasswordRequired,
        other => other,
    })?;
    if pdf.get_num_pages().map_err(error)? == 0 {
        return Err(Error::InvalidInput("the PDF has no pages".into()));
    }
    Ok(pdf)
}

/// Warns about properties of the input that a change of the file affects.
pub(super) fn warn_about(cx: &Context<'_>, pdf: &QPdf) {
    if is_signed(pdf) {
        cx.warn("This PDF has a digital signature. The change makes the signature invalid.");
    }
}

fn is_signed(pdf: &QPdf) -> bool {
    let form = pdf.get_root().and_then(|root| dict(&root, "/AcroForm"));
    // Bit 1 of /SigFlags: the document contains a signature.
    form.and_then(|form| integer(&form, "/SigFlags"))
        .is_some_and(|flags| flags & 1 != 0)
        || objects(pdf).into_iter().any(|(_, object)| {
            super::object::as_dict(object).is_some_and(|dict| {
                dict.has("/ByteRange")
                    && matches!(name(&dict, "/Type").as_deref(), None | Some("/Sig"))
            })
        })
}

/// All indirect objects that the document uses, by ID. Generations above 0 are very rare, and
/// leaving them out only means that Ciut does not optimize them.
pub(super) fn objects(pdf: &QPdf) -> Vec<(u32, QPdfObject)> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut next: Vec<QPdfObject> = pdf.get_trailer().into_iter().map(Into::into).collect();
    while let Some(object) = next.pop() {
        if object.is_indirect() {
            let id = (object.get_id(), object.get_generation());
            if !seen.insert(id) {
                continue;
            }
            if id.1 == 0 {
                found.push((id.0, object.clone()));
            }
        }
        let dictionary = match object.get_type() {
            Type::Array => {
                next.extend(QPdfArray::from(object).iter());
                continue;
            }
            Type::Stream => QPdfStream::from(object).get_dictionary(),
            Type::Dictionary => object.into(),
            _ => continue,
        };
        next.extend(
            dictionary
                .keys()
                .iter()
                .filter_map(|key| dictionary.get(key)),
        );
    }
    found.sort_unstable_by_key(|(id, _)| *id);
    found
}

pub(super) fn writer(pdf: &QPdf) -> QPdfWriter {
    let mut writer = pdf.writer();
    writer
        .object_stream_mode(ObjectStreamMode::Generate)
        .compress_streams(true);
    writer
}

/// Writes the result. The caller must [`verify`] it.
pub(super) fn write(
    cx: &Context<'_>,
    writer: &QPdfWriter,
    mut output: OutputFile,
) -> Result<OutputFile> {
    cx.check_cancelled()?;
    // On Windows, qpdf cannot open a file that is already open for writing.
    output.close();
    writer.write(output.path()).map_err(error)?;
    cx.check_cancelled()?;
    Ok(output)
}

/// Reads the result again. Damage that the input already had is only a warning.
pub(super) fn verify(
    cx: &Context<'_>,
    output: &OutputFile,
    password: Option<&Password>,
    pages: usize,
    input_is_clean: impl FnOnce() -> bool,
) -> Result<()> {
    if !check(output, password, pages, input_is_clean)? {
        warn_about_damage(cx);
    }
    Ok(())
}

/// Reads the result again. Returns false if it has damage that the input had too.
pub(super) fn check(
    output: &OutputFile,
    password: Option<&Password>,
    pages: usize,
    input_is_clean: impl FnOnce() -> bool,
) -> Result<bool> {
    let result = open(output.path(), password)?;
    if result.get_num_pages().map_err(error)? as usize != pages {
        return Err(Error::Failed(
            "the result has the wrong number of pages".into(),
        ));
    }
    if is_clean(&result) {
        return Ok(true);
    }
    if input_is_clean() {
        return Err(Error::Failed("the result cannot be read again".into()));
    }
    Ok(false)
}

pub(super) fn warn_about_damage(cx: &Context<'_>) {
    cx.warn("The original PDF has damaged parts. The result may have them too.");
}

/// Reads all objects and unpacks their data. Unlike `qpdf --check`, this does not decode JPEG
/// images: that takes minutes for a large file, and Ciut makes them itself or copies them as they
/// are.
pub(super) fn is_clean(pdf: &QPdf) -> bool {
    let readable = objects(pdf)
        .into_iter()
        .filter_map(|(_, object)| as_stream(object))
        .all(|stream| stream.get_data(StreamDecodeLevel::Generalized).is_ok());
    readable && !pdf.more_warnings()
}

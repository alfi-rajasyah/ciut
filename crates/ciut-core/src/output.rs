use std::{
    borrow::Cow,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    mem,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use tempfile::{NamedTempFile, TempPath};

use crate::{Error, Result};

/// Longest file name that common file systems accept.
const MAX_NAME_BYTES: usize = 255;
/// Room for a number such as `-1000` after the stem.
const NUMBER_BYTES: usize = 5;
const MAX_NUMBER: u32 = 9999;

/// Where a job saves its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// Next to the first input. A number is added if the name is taken.
    BesideInput,
    /// In this folder, which is created if needed. A number is added if the name is taken.
    Folder(PathBuf),
    /// Exactly this file. The job fails if it exists.
    File(PathBuf),
    /// Replaces the input. Only for one input and one output of the same type. The user
    /// interface must get an explicit choice from the user first.
    InPlace,
}

/// A saved result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub path: PathBuf,
    pub bytes: u64,
}

/// A result that is not saved yet. It is a temporary file in the destination folder, and
/// dropping it deletes it.
#[derive(Debug)]
pub struct OutputFile {
    /// `None` after [`Self::close`].
    file: Option<File>,
    temp: TempPath,
    target: Target,
    mode: Option<u32>,
}

#[derive(Debug)]
enum Target {
    Numbered {
        folder: PathBuf,
        stem: OsString,
        extension: String,
    },
    Exact(PathBuf),
    Replace(PathBuf),
}

impl OutputFile {
    fn new(folder: &Path, extension: &str, target: Target, mode: Option<u32>) -> Result<Self> {
        let suffix = format!(".{extension}");
        let mut builder = tempfile::Builder::new();
        builder.prefix(".ciut-").suffix(&suffix);
        // Without an input there is nothing to copy the permissions from, so use the defaults of
        // the system. Otherwise the temporary file stays private until it is saved.
        #[cfg(unix)]
        if mode.is_none() {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o666));
        }
        let (file, temp) = NamedTempFile::into_parts(builder.tempfile_in(folder)?);
        Ok(Self {
            file: Some(file),
            temp,
            target,
            mode,
        })
    }

    /// The temporary path, for a program such as FFmpeg that writes the file itself. It has the
    /// extension of the final file, and the file already exists.
    pub fn path(&self) -> &Path {
        &self.temp
    }

    /// Current size.
    pub fn bytes(&self) -> io::Result<u64> {
        // By path, because an external program may have replaced the file.
        Ok(fs::metadata(&self.temp)?.len())
    }

    /// Closes the file until something uses it. A job with many outputs needs this, because the
    /// system limits the number of open files.
    pub(crate) fn close(&mut self) {
        self.file = None;
    }

    fn file(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            let file = OpenOptions::new().read(true).write(true).open(&self.temp)?;
            self.file = Some(file);
        }
        self.file
            .as_mut()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// Moves the content of `path` here.
    pub(crate) fn take(&mut self, path: &Path) -> io::Result<()> {
        if fs::rename(path, &self.temp).is_ok() {
            return Ok(());
        }
        // Some versions of Windows cannot replace a file that is open.
        io::copy(&mut File::open(path)?, self.file()?)?;
        fs::remove_file(path)
    }

    fn commit(self) -> Result<Output> {
        let Self {
            file,
            mut temp,
            target,
            mode,
        } = self;
        drop(file);
        // The content must be on disk before the name appears, or a power loss can leave an
        // empty file where the original was. Windows needs write access to flush.
        retry((), |()| {
            let file = OpenOptions::new().write(true).open(&temp);
            file.map_err(|error| (error, ()))
        })
        .map_err(|(error, ())| error)?
        .sync_all()?;
        set_mode(&temp, mode)?;
        let bytes = fs::metadata(&temp)?.len();

        temp = with_long_path(temp)?;
        let path = match target {
            Target::Replace(path) => {
                persist(temp, &long_path(&path)).map_err(|(error, _)| error)?;
                path
            }
            Target::Exact(path) => {
                if let Err((error, _)) = persist_new(temp, &path) {
                    return Err(match error.kind() {
                        io::ErrorKind::AlreadyExists => Error::OutputExists,
                        _ => error.into(),
                    });
                }
                path
            }
            Target::Numbered {
                folder,
                stem,
                extension,
            } => {
                let mut number = 1;
                loop {
                    let path = folder.join(numbered_name(&stem, number, &extension));
                    match persist_new(temp, &path) {
                        Ok(()) => break path,
                        Err((error, back))
                            if error.kind() == io::ErrorKind::AlreadyExists
                                && number < MAX_NUMBER =>
                        {
                            temp = back;
                            number += 1;
                        }
                        Err((error, _)) => return Err(error.into()),
                    }
                }
            }
        };
        Ok(Output { path, bytes })
    }
}

impl Write for OutputFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.file()?.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file()?.flush()
    }
}

impl Read for OutputFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file()?.read(buffer)
    }
}

impl Seek for OutputFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file()?.seek(position)
    }
}

/// Saves all files or none of them.
pub(crate) fn commit(files: Vec<OutputFile>) -> Result<Vec<Output>> {
    let mut saved: Vec<Output> = Vec::with_capacity(files.len());
    for file in files {
        match file.commit() {
            Ok(output) => saved.push(output),
            Err(error) => {
                // A replaced original is never in this list, because that is always one file.
                for output in saved {
                    let _ = fs::remove_file(output.path);
                }
                return Err(error);
            }
        }
    }
    Ok(saved)
}

/// The checked destination of a running job.
pub(crate) struct Plan {
    place: Place,
    mode: Option<u32>,
}

enum Place {
    Folder(PathBuf),
    File(PathBuf),
    Replace(PathBuf),
}

impl Plan {
    /// Fails early, so a long job does not end with an error that was already certain.
    pub(crate) fn new(destination: &Destination, inputs: &[PathBuf]) -> Result<Self> {
        let place = match destination {
            Destination::BesideInput => {
                let input = inputs
                    .first()
                    .ok_or_else(|| Error::InvalidOptions("choose an output folder".into()))?;
                Place::Folder(folder_of(input))
            }
            Destination::Folder(folder) => Place::Folder(folder.clone()),
            Destination::File(path) => {
                // Not `exists`, which is false for a broken symbolic link.
                if fs::symlink_metadata(path).is_ok() {
                    return Err(Error::OutputExists);
                }
                Place::File(path.clone())
            }
            Destination::InPlace => match inputs {
                // Replace the file behind a symbolic link, not the link.
                [input] => Place::Replace(fs::canonicalize(input)?),
                _ => {
                    return Err(Error::InvalidOptions(
                        "only a single file can be replaced".into(),
                    ));
                }
            },
        };
        Ok(Self {
            place,
            mode: shared_mode(inputs)?,
        })
    }

    pub(crate) fn folder(&self) -> &Path {
        match &self.place {
            Place::Folder(folder) => folder,
            Place::File(path) | Place::Replace(path) => match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            },
        }
    }

    pub(crate) fn create(
        &self,
        named_after: Option<&Path>,
        suffix: &str,
        extension: &str,
    ) -> Result<OutputFile> {
        let stem = named_after
            .and_then(|path| path.file_stem())
            .unwrap_or_default();
        let stem = if suffix.is_empty() {
            stem.to_owned()
        } else {
            let room = MAX_NAME_BYTES - NUMBER_BYTES - suffix.len() - extension.len() - 2;
            let mut name = shorten(stem, room);
            name.push("-");
            name.push(suffix);
            name
        };
        self.open(stem, extension)
    }

    pub(crate) fn create_named(&self, stem: &str, extension: &str) -> Result<OutputFile> {
        self.open(safe_stem(stem).into(), extension)
    }

    fn open(&self, stem: OsString, extension: &str) -> Result<OutputFile> {
        let (folder, target) = match &self.place {
            Place::Folder(folder) => (
                folder.clone(),
                Target::Numbered {
                    folder: folder.clone(),
                    stem: shorten(&stem, MAX_NAME_BYTES - NUMBER_BYTES - extension.len() - 1),
                    extension: extension.to_owned(),
                },
            ),
            Place::File(path) => (folder_of(path), Target::Exact(path.clone())),
            Place::Replace(path) => {
                let same_type = path
                    .extension()
                    .and_then(OsStr::to_str)
                    .is_some_and(|current| same_extension(current, extension));
                if !same_type {
                    return Err(Error::InvalidOptions(
                        "a file cannot be replaced by another file type".into(),
                    ));
                }
                (folder_of(path), Target::Replace(path.clone()))
            }
        };
        fs::create_dir_all(&folder)?;
        OutputFile::new(&folder, extension, target, self.mode)
    }
}

/// Replaces the file, or creates it, in one step. The old file stays complete if this fails.
pub(crate) fn replace(path: &Path, content: &[u8]) -> Result<()> {
    let mode = if path.exists() {
        shared_mode(&[path.to_owned()])?
    } else {
        None
    };
    let target = Target::Replace(path.to_owned());
    let mut output = OutputFile::new(&folder_of(path), "tmp", target, mode)?;
    output.write_all(content)?;
    output.commit()?;
    Ok(())
}

fn folder_of(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
        _ => PathBuf::from("."),
    }
}

fn same_extension(a: &str, b: &str) -> bool {
    let normal = |text: &str| match text.to_ascii_lowercase().as_str() {
        "jpeg" => "jpg".to_owned(),
        "tiff" => "tif".to_owned(),
        other => other.to_owned(),
    };
    normal(a) == normal(b)
}

fn numbered_name(stem: &OsStr, number: u32, extension: &str) -> OsString {
    let mut name = stem.to_owned();
    if number > 1 {
        name.push(format!("-{number}"));
    }
    name.push(".");
    name.push(extension);
    name
}

/// Cuts a name that would be too long with its suffix. Names that are not Unicode stay as they
/// are, because they cannot be cut safely.
fn shorten(stem: &OsStr, max_bytes: usize) -> OsString {
    match stem.to_str() {
        Some(text) => text[..text.floor_char_boundary(max_bytes)].into(),
        None => stem.to_owned(),
    }
}

/// Makes a name from an untrusted source safe on all three operating systems.
pub fn safe_stem(text: &str) -> String {
    let replaced: String = text
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // A leading dot hides the file. Windows drops dots and spaces at the end.
    let trimmed = replaced.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        return "file".into();
    }
    // Windows reserves these names, also when an extension follows.
    let base = trimmed.split('.').next().unwrap_or_default().trim_end();
    let base = base.to_ascii_uppercase();
    let numbered_device = |prefix: &str| {
        base.strip_prefix(prefix).is_some_and(|rest| {
            matches!(
                rest.chars().collect::<Vec<_>>()[..],
                ['0'..='9' | '¹' | '²' | '³']
            )
        })
    };
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || numbered_device("COM")
        || numbered_device("LPT");
    if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// The standard library accepts long paths on Windows, but tempfile gives paths to the system as
/// they are. The system then refuses 260 characters or more, unless the path starts with `\\?\`.
/// Shorter paths stay as they are.
#[cfg(windows)]
fn long_path(path: &Path) -> Cow<'_, Path> {
    use std::path::{Component, Prefix, absolute};

    let Ok(full) = absolute(path) else {
        return path.into();
    };
    // Some functions of the system have a slightly lower limit.
    if full.as_os_str().len() < 240 {
        return path.into();
    }
    let Some(Component::Prefix(prefix)) = full.components().next() else {
        return path.into();
    };
    let (start, rest) = match (prefix.kind(), full.to_str()) {
        (Prefix::Disk(_), Some(full)) => (r"\\?\", full),
        (Prefix::UNC(..), Some(full)) => (r"\\?\UNC", &full[1..]),
        _ => return path.into(),
    };
    PathBuf::from(format!("{start}{rest}")).into()
}

#[cfg(not(windows))]
fn long_path(path: &Path) -> Cow<'_, Path> {
    path.into()
}

/// The same temporary file, with a path that tempfile can move.
fn with_long_path(temp: TempPath) -> io::Result<TempPath> {
    let Cow::Owned(path) = long_path(&temp) else {
        return Ok(temp);
    };
    let long = TempPath::try_from_path(path)?;
    // Dropping it would delete the file.
    mem::forget(temp);
    Ok(long)
}

/// Moves the file to `path` and never overwrites. Gives the file back if that fails.
fn persist_new(temp: TempPath, path: &Path) -> std::result::Result<(), (io::Error, TempPath)> {
    let path = &*long_path(path);
    let result = retry(temp, |temp| {
        let result = temp.persist_noclobber(path);
        result.map_err(|error| (error.error, error.path))
    });
    let temp = match result {
        Ok(()) => return Ok(()),
        Err((error, temp)) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err((error, temp));
        }
        Err((_, temp)) => temp,
    };
    // Some file systems, such as exFAT on a USB drive, cannot do this in one step. Reserve the
    // name with an empty file and then replace that file.
    if let Err(reserve) = File::create_new(path) {
        return Err((reserve, temp));
    }
    persist(temp, path).inspect_err(|_| {
        let _ = fs::remove_file(path);
    })
}

/// Moves the file to `path` and replaces a file there. Gives the file back if that fails.
fn persist(temp: TempPath, path: &Path) -> std::result::Result<(), (io::Error, TempPath)> {
    retry(temp, |temp| {
        let result = temp.persist(path);
        result.map_err(|error| (error.error, error.path))
    })
}

/// On Windows, other programs such as a virus scanner often open a new file for a moment, and
/// nobody else can open or move it then. This tries again for about a second. `action` gives back
/// the value that it needs for the next try.
fn retry<V, T>(
    mut value: V,
    mut action: impl FnMut(V) -> std::result::Result<T, (io::Error, V)>,
) -> std::result::Result<T, (io::Error, V)> {
    let mut wait = Duration::from_millis(10);
    loop {
        match action(value) {
            Err((error, back)) if wait < Duration::from_secs(1) && is_in_use(&error) => {
                thread::sleep(wait);
                wait *= 2;
                value = back;
            }
            result => return result,
        }
    }
}

fn is_in_use(error: &io::Error) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    cfg!(windows)
        && matches!(
            error.raw_os_error(),
            Some(ACCESS_DENIED | SHARING_VIOLATION)
        )
}

/// The permissions that all inputs have in common, so a result is never easier to read than its
/// source.
#[cfg(unix)]
fn shared_mode(inputs: &[PathBuf]) -> Result<Option<u32>> {
    use std::os::unix::fs::PermissionsExt;
    let mut shared = None;
    for input in inputs {
        let mode = fs::metadata(input)?.permissions().mode() & 0o777;
        shared = Some(shared.map_or(mode, |shared| shared & mode));
    }
    Ok(shared.map(|mode| mode | 0o600))
}

/// Windows applies the permissions of the folder.
#[cfg(not(unix))]
fn shared_mode(_: &[PathBuf]) -> Result<Option<u32>> {
    Ok(None)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match mode {
        Some(mode) => fs::set_permissions(path, fs::Permissions::from_mode(mode)),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: Option<u32>) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn waits_for_another_program() {
        use std::os::windows::fs::OpenOptionsExt;

        let folder = tempfile::tempdir().unwrap();
        for name in ["new.jpg", "old.jpg"] {
            let path = folder.path().join(name);
            let place = if name == "old.jpg" {
                fs::write(&path, b"old").unwrap();
                Place::Replace(path.clone())
            } else {
                Place::File(path.clone())
            };
            let mut output = Plan { place, mode: None }.create_named("a", "jpg").unwrap();
            output.write_all(b"new").unwrap();
            output.close();
            let mut scanner = OpenOptions::new();
            let scanner = scanner
                .read(true)
                .share_mode(0)
                .open(output.path())
                .unwrap();
            let scan = thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                drop(scanner);
            });
            output.commit().unwrap();
            scan.join().unwrap();
            assert_eq!(fs::read(path).unwrap(), b"new");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn marks_only_long_paths() {
        let name = "a".repeat(250);
        for (path, expected) in [
            (r"C:\short.jpg".to_owned(), r"C:\short.jpg".to_owned()),
            (format!(r"C:\x\..\{name}"), format!(r"\\?\C:\{name}")),
            (format!("C:/{name}"), format!(r"\\?\C:\{name}")),
            (format!(r"\\s\d\{name}"), format!(r"\\?\UNC\s\d\{name}")),
            (format!(r"\\?\C:\{name}"), format!(r"\\?\C:\{name}")),
        ] {
            assert_eq!(long_path(Path::new(&path)), Path::new(&expected));
        }
    }

    #[test]
    fn makes_untrusted_names_safe() {
        assert_eq!(safe_stem("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_stem("C:\\a?.b"), "C__a_.b");
        assert_eq!(safe_stem(" ... "), "file");
        assert_eq!(safe_stem("con"), "_con");
        assert_eq!(safe_stem("LPT1.x"), "_LPT1.x");
        assert_eq!(safe_stem("Concert"), "Concert");
    }

    #[test]
    fn shortens_at_a_character_boundary() {
        assert_eq!(shorten(OsStr::new("aéé"), 4), "aé");
    }
}

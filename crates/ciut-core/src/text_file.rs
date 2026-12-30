use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

use crate::{Error, Result, output};

const BOM: &str = "\u{feff}";

/// A text file that the user can change. It remembers the file on the disk, so that saving never
/// drops the changes of another program.
#[derive(Clone, Debug)]
pub struct TextFile {
    path: PathBuf,
    /// The file as it was last read or saved.
    bytes: Vec<u8>,
    text: String,
    has_bom: bool,
    has_crlf: bool,
    is_utf8: bool,
}

impl TextFile {
    /// Reads the file. `None` if it is larger than `max_bytes`.
    pub fn open(path: &Path, max_bytes: u64) -> io::Result<Option<Self>> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)?;
        Ok((bytes.len() as u64 <= max_bytes).then(|| Self::new(path.to_owned(), bytes)))
    }

    fn new(path: PathBuf, bytes: Vec<u8>) -> Self {
        let content = String::from_utf8_lossy(&bytes);
        let body = content.strip_prefix(BOM).unwrap_or(&content);
        let crlf = body.matches("\r\n").count();
        Self {
            has_bom: body.len() < content.len(),
            // A file with both kinds of line ends gets the more common one when it is saved.
            has_crlf: crlf > body.matches('\n').count() - crlf,
            is_utf8: std::str::from_utf8(&bytes).is_ok(),
            text: body.replace("\r\n", "\n"),
            path,
            bytes,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The text with `\n` at the end of each line, and `\u{fffd}` for what is not UTF-8.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether [`Self::text`] is the whole content. Saving any other file would damage it.
    pub fn is_utf8(&self) -> bool {
        self.is_utf8
    }

    /// Replaces the file with this text and the line ends that it had. The old file stays complete
    /// if anything fails.
    ///
    /// Fails with [`Error::InputChanged`] if another program changed or removed the file, unless
    /// `overwrite` is set.
    pub fn save(&mut self, text: &str, overwrite: bool) -> Result<()> {
        if !self.is_utf8 {
            return Err(Error::Unsupported);
        }
        if !overwrite && !self.is_unchanged()? {
            return Err(Error::InputChanged);
        }
        let mut content = String::new();
        if self.has_bom {
            content.push_str(BOM);
        }
        if self.has_crlf {
            content.push_str(&text.replace('\n', "\r\n"));
        } else {
            content.push_str(text);
        }
        // Replace the file behind a symbolic link, not the link.
        let path = match fs::canonicalize(&self.path) {
            Ok(path) => {
                // Moving a new file over a file ignores that the old one is read-only.
                OpenOptions::new().write(true).open(&path)?;
                path
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => self.path.clone(),
            Err(error) => return Err(error.into()),
        };
        output::replace(&path, content.as_bytes())?;
        self.bytes = content.into_bytes();
        text.clone_into(&mut self.text);
        Ok(())
    }

    fn is_unchanged(&self) -> io::Result<bool> {
        match Self::open(&self.path, self.bytes.len() as u64) {
            Ok(now) => Ok(now.is_some_and(|now| now.bytes == self.bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(path: &Path) -> TextFile {
        TextFile::open(path, 1000).unwrap().unwrap()
    }

    #[test]
    fn keeps_the_format_of_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        for (before, text, after) in [
            ("a\nb\n", "a\nb\n", "a\nb\nc"),
            ("\u{feff}a\r\nb", "a\nb", "\u{feff}a\r\nb\r\nc"),
            ("", "", "\nc"),
            ("a\r\nb\r\nc\n", "a\nb\nc\n", "a\r\nb\r\nc\r\nc"),
        ] {
            fs::write(&path, before).unwrap();
            let mut file = open(&path);
            assert_eq!(file.text(), text);
            let new = format!("{}\nc", text.trim_end_matches('\n'));
            file.save(&new, false).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), after);
            assert_eq!(file.text(), new);
            // The file on the disk is the known one again.
            file.save("x", false).unwrap();
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn never_drops_the_changes_of_another_program() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut file = open(&path);
        for other in ["two", "longer"] {
            fs::write(&path, other).unwrap();
            let result = file.save("mine", false);
            assert!(matches!(result, Err(Error::InputChanged)));
            assert_eq!(fs::read_to_string(&path).unwrap(), other);
        }
        file.save("mine", true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");

        fs::remove_file(&path).unwrap();
        assert!(matches!(file.save("a", false), Err(Error::InputChanged)));
        file.save("a", true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "a");
    }

    #[test]
    fn does_not_damage_other_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        fs::write(&path, b"caf\xe9").unwrap();
        let mut file = open(&path);
        assert_eq!(file.text(), "caf\u{fffd}");
        assert!(!file.is_utf8());
        assert!(matches!(file.save("x", true), Err(Error::Unsupported)));
        assert_eq!(fs::read(&path).unwrap(), b"caf\xe9");
        assert!(TextFile::open(&path, 3).unwrap().is_none());
        assert!(TextFile::open(folder.path(), 3).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_links_and_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let folder = tempfile::tempdir().unwrap();
        let (path, link) = (folder.path().join("real"), folder.path().join("a.md"));
        fs::write(&path, "a").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&path, &link).unwrap();
        open(&link).save("b", false).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&path).unwrap(), "b");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn respects_a_read_only_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        fs::write(&path, "a").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
        // An administrator can write to it anyway.
        if OpenOptions::new().write(true).open(&path).is_err() {
            assert!(open(&path).save("b", true).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "a");
        }
        #[cfg(windows)]
        #[expect(clippy::permissions_set_readonly_false, reason = "to delete the file")]
        {
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(false);
            fs::set_permissions(&path, permissions).unwrap();
        }
    }
}

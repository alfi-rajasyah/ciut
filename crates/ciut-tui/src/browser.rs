//! The files and folders of one folder, as the file list shows them.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use ciut_core::FileKind;

use crate::paths;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: PathBuf,
    pub kind: FileKind,
    pub bytes: u64,
}

impl File {
    /// `None` if the path is not a file, or not of a type that Ciut supports.
    pub fn open(path: PathBuf) -> Option<Self> {
        let kind = FileKind::from_path(&path)?;
        let metadata = fs::metadata(&path).ok().filter(fs::Metadata::is_file)?;
        Some(Self {
            path,
            kind,
            bytes: metadata.len(),
        })
    }

    pub fn name(&self) -> String {
        name(&self.path)
    }
}

pub enum Entry {
    Parent,
    Folder(PathBuf),
    File(File),
    /// A Markdown file. Ciut has no action for it, and only opens it in another program.
    Document {
        path: PathBuf,
        bytes: u64,
    },
}

impl Entry {
    fn file(path: PathBuf) -> Option<Self> {
        if !is_markdown(&path) {
            return File::open(path).map(Self::File);
        }
        let metadata = fs::metadata(&path).ok().filter(fs::Metadata::is_file)?;
        Some(Self::Document {
            path,
            bytes: metadata.len(),
        })
    }
}

pub struct Browser {
    folder: PathBuf,
    /// All entries, before the filters.
    all: Vec<Entry>,
    /// Indexes into `all`.
    shown: Vec<usize>,
    cursor: usize,
    filter: Option<FileKind>,
    hidden: bool,
}

impl Browser {
    pub fn new(folder: PathBuf) -> io::Result<Self> {
        let mut browser = Self {
            all: Vec::new(),
            shown: Vec::new(),
            folder: PathBuf::new(),
            cursor: 0,
            filter: None,
            hidden: false,
        };
        browser.open(folder)?;
        Ok(browser)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn filter(&self) -> Option<FileKind> {
        self.filter
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn len(&self) -> usize {
        self.shown.len()
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.shown.iter().map(|&index| &self.all[index])
    }

    pub fn files(&self) -> impl Iterator<Item = &File> {
        self.entries().filter_map(|entry| match entry {
            Entry::File(file) => Some(file),
            _ => None,
        })
    }

    pub fn current(&self) -> Option<&Entry> {
        self.shown.get(self.cursor).map(|&index| &self.all[index])
    }

    pub fn move_to(&mut self, index: usize) {
        self.cursor = index.min(self.shown.len().saturating_sub(1));
    }

    /// Shows another folder. Keeps the current one if it cannot be read.
    pub fn open(&mut self, folder: PathBuf) -> io::Result<()> {
        // Absolute, so the parent folder is known. Not canonical, because that would replace the
        // symbolic links that the user came through.
        let folder = paths::clean(folder);
        self.all = read(&folder)?;
        self.folder = folder;
        self.apply_filters();
        // Below the parent folder, if there is something.
        self.move_to(1);
        Ok(())
    }

    pub fn open_parent(&mut self) -> io::Result<()> {
        let Some(parent) = self.folder.parent().map(Path::to_owned) else {
            return Ok(());
        };
        let from = self.folder.clone();
        self.open(parent)?;
        self.point_at(&from);
        Ok(())
    }

    /// Reads the folder again.
    pub fn reload(&mut self) -> io::Result<()> {
        let all = read(&self.folder)?;
        self.keep_cursor(|browser| {
            browser.all = all;
            browser.apply_filters();
        });
        Ok(())
    }

    pub fn next_filter(&mut self) {
        self.filter = match self.filter {
            None => Some(FileKind::Pdf),
            Some(FileKind::Pdf) => Some(FileKind::Image),
            Some(FileKind::Image) => Some(FileKind::Video),
            Some(FileKind::Video) => Some(FileKind::Audio),
            Some(FileKind::Audio) => None,
        };
        self.keep_cursor(Self::apply_filters);
    }

    pub fn toggle_hidden(&mut self) {
        self.hidden = !self.hidden;
        self.keep_cursor(Self::apply_filters);
    }

    /// Moves the cursor to this path, if the list shows it.
    pub fn point_at(&mut self, path: &Path) {
        let found = self.entries().position(|entry| entry_path(entry) == path);
        if let Some(index) = found {
            self.cursor = index;
        }
    }

    pub fn point_at_first_file(&mut self) {
        let found = self
            .entries()
            .position(|entry| matches!(entry, Entry::File(_)));
        if let Some(index) = found {
            self.cursor = index;
        }
    }

    fn keep_cursor(&mut self, change: impl FnOnce(&mut Self)) {
        let current = self.current().map(|entry| entry_path(entry).to_owned());
        change(self);
        self.move_to(self.cursor);
        if let Some(path) = current {
            self.point_at(&path);
        }
    }

    fn apply_filters(&mut self) {
        let shows = |entry: &Entry| match entry {
            Entry::Parent => true,
            Entry::Folder(path) => self.hidden || !is_hidden(path),
            Entry::File(file) => {
                (self.hidden || !is_hidden(&file.path))
                    && self.filter.is_none_or(|kind| kind == file.kind)
            }
            Entry::Document { path, .. } => {
                (self.hidden || !is_hidden(path)) && self.filter.is_none()
            }
        };
        self.shown = (0..self.all.len())
            .filter(|&index| shows(&self.all[index]))
            .collect();
    }
}

/// The last part of a path, or all of it for a root such as `/`.
pub fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn entry_path(entry: &Entry) -> &Path {
    match entry {
        Entry::Parent => Path::new(".."),
        Entry::Folder(path) | Entry::Document { path, .. } => path,
        Entry::File(file) => &file.path,
    }
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
}

fn is_markdown(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["md", "markdown"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

fn read(folder: &Path) -> io::Result<Vec<Entry>> {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            folders.push(path);
        } else if let Some(file) = Entry::file(path) {
            files.push(file);
        }
    }
    folders.sort_by_cached_key(|path| name(path).to_lowercase());
    files.sort_by_cached_key(|file| name(entry_path(file)).to_lowercase());

    let parent = folder.parent().map(|_| Entry::Parent);
    Ok(parent
        .into_iter()
        .chain(folders.into_iter().map(Entry::Folder))
        .chain(files)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(browser: &Browser) -> Vec<String> {
        browser
            .entries()
            .map(|entry| name(entry_path(entry)))
            .collect()
    }

    #[test]
    fn lists_markdown_files_apart_from_the_files_with_actions() {
        let root = tempfile::tempdir().unwrap();
        for file in ["b.pdf", "a.md", "C.MARKDOWN", ".d.md"] {
            fs::write(root.path().join(file), "x").unwrap();
        }
        fs::create_dir(root.path().join("folder.md")).unwrap();
        let mut browser = Browser::new(root.path().to_owned()).unwrap();
        assert_eq!(
            labels(&browser)[1..],
            ["folder.md", "a.md", "b.pdf", "C.MARKDOWN"]
        );
        assert_eq!(browser.files().count(), 1);
        browser.next_filter();
        assert_eq!(labels(&browser)[1..], ["folder.md", "b.pdf"]);
    }

    #[test]
    fn lists_filters_and_navigates() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("sub")).unwrap();
        for file in ["b.pdf", "A.jpg", "notes.txt", ".hidden.pdf"] {
            fs::write(root.path().join(file), "x").unwrap();
        }
        let mut browser = Browser::new(root.path().to_owned()).unwrap();
        assert_eq!(labels(&browser)[1..], ["sub", "A.jpg", "b.pdf"]);

        browser.move_to(3);
        browser.next_filter();
        assert_eq!(labels(&browser)[1..], ["sub", "b.pdf"]);
        assert_eq!(browser.cursor(), 2, "the cursor stays on b.pdf");
        browser.toggle_hidden();
        assert_eq!(labels(&browser)[1..], ["sub", ".hidden.pdf", "b.pdf"]);

        fs::write(root.path().join("a.pdf"), "x").unwrap();
        browser.reload().unwrap();
        assert_eq!(browser.cursor(), 4, "the cursor is still on b.pdf");

        browser.open(root.path().join("sub")).unwrap();
        assert_eq!(browser.len(), 1);
        browser.open_parent().unwrap();
        assert_eq!(browser.cursor(), 1, "the cursor is on the folder we left");

        assert!(browser.open(root.path().join("missing")).is_err());
        assert_eq!(browser.folder(), root.path());
    }
}

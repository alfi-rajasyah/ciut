use std::{
    ffi::OsStr,
    fs::{self, DirBuilder, File},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use super::DownloadError;
use crate::Result;

const PREFIX: &str = ".ciut-download-";
const LOCK: &str = "lock";
/// How long an unfinished download can be continued.
const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A hidden folder for one unfinished download, in the folder that gets the result. The same
/// download finds it again and continues.
pub(super) struct WorkFolder {
    path: PathBuf,
    /// Held while the folder is in use, also against another Ciut.
    lock: Lock,
}

struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Closing the file is not enough. A program that starts at this moment on another thread
        // has a copy of the open file for a short time, and the copy would keep the lock.
        let _ = self.0.unlock();
    }
}

impl WorkFolder {
    /// `key` is everything that decides what the files contain.
    pub(super) fn open(parent: &Path, key: &impl Hash) -> Result<Self> {
        fs::create_dir_all(parent)?;
        delete_old(parent);
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        // The hash does not tell anyone the address.
        let path = parent.join(format!("{PREFIX}{:016x}", hasher.finish()));
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error.into()),
            _ => {}
        }
        // Someone else could have put a link here.
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
        }
        let lock = lock(&path)?.ok_or(DownloadError::AlreadyRunning)?;
        Ok(Self { path, lock })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// The files of the download.
    pub(super) fn files(&self) -> io::Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            if entry.file_name() != LOCK {
                files.push(entry.path());
            }
        }
        files.sort();
        Ok(files)
    }

    pub(super) fn delete(self) {
        let Self { path, lock } = self;
        // Windows cannot delete an open file.
        drop(lock);
        let _ = fs::remove_dir_all(path);
    }

    /// Keeps the files to continue later, if there are any.
    pub(super) fn keep(self) {
        if self.files().is_ok_and(|files| files.is_empty()) {
            self.delete();
        }
    }
}

/// `None` if the folder is in use.
fn lock(folder: &Path) -> io::Result<Option<Lock>> {
    // Opening it for writing also marks the folder as used today.
    let file = File::create(folder.join(LOCK))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Lock(file))),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

/// Errors do not matter here, because the next download tries again.
fn delete_old(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if !is_work_folder(&entry.file_name()) || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        let path = entry.path();
        let is_old = fs::metadata(path.join(LOCK))
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|used| used.elapsed().is_ok_and(|age| age > KEEP));
        if is_old && let Ok(Some(lock)) = lock(&path) {
            WorkFolder { path, lock }.delete();
        }
    }
}

fn is_work_folder(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(PREFIX))
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::Error;

    #[test]
    fn finds_the_files_again() {
        let parent = tempfile::tempdir().unwrap();
        let folder = WorkFolder::open(parent.path(), &1).unwrap();
        fs::write(folder.path().join("media.part"), "half").unwrap();
        assert!(matches!(
            WorkFolder::open(parent.path(), &1),
            Err(Error::Download(DownloadError::AlreadyRunning))
        ));
        folder.keep();

        let folder = WorkFolder::open(parent.path(), &1).unwrap();
        assert_eq!(folder.files().unwrap().len(), 1);
        folder.delete();

        WorkFolder::open(parent.path(), &1).unwrap().keep();
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    #[cfg(unix)]
    fn closes_while_other_programs_start() {
        use std::{process::Command, thread};

        use crate::{CancelToken, process};

        let parent = tempfile::tempdir().unwrap();
        let folder = WorkFolder::open(parent.path(), &1).unwrap();
        fs::write(folder.path().join("media.part"), "half").unwrap();
        folder.keep();
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..50 {
                        process::run(Command::new("true"), &CancelToken::default(), |_| {})
                            .unwrap();
                    }
                });
            }
            for _ in 0..500 {
                WorkFolder::open(parent.path(), &1).unwrap().keep();
            }
        });
    }

    #[test]
    fn deletes_only_old_downloads() {
        let parent = tempfile::tempdir().unwrap();
        let other = parent.path().join(".ciut-download-notes");
        fs::create_dir(&other).unwrap();
        for key in [1, 2] {
            let folder = WorkFolder::open(parent.path(), &key).unwrap();
            fs::write(folder.path().join("media.part"), "half").unwrap();
            if key == 1 {
                let old = SystemTime::now() - 2 * KEEP;
                folder.lock.0.set_modified(old).unwrap();
            }
            folder.keep();
        }
        WorkFolder::open(parent.path(), &3).unwrap().keep();
        assert!(other.exists());
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 2);
    }
}

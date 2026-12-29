use std::{
    env,
    fs::{self, File},
    io,
    path::Path,
    time::Duration,
};

use tempfile::TempDir;

const PREFIX: &str = "ciut-web-";
const LOCK: &str = "lock";

/// The temporary folder of one server. Only the current user can open it, and dropping it
/// deletes it with all files.
pub struct Folder {
    /// Shows other servers that this one still runs. Closed before the folder is deleted, because
    /// Windows does not delete open files.
    _lock: File,
    root: TempDir,
}

impl Folder {
    pub fn new() -> io::Result<Self> {
        let parent = env::temp_dir();
        remove_abandoned(&parent, Duration::from_secs(60));
        Self::new_in(&parent)
    }

    fn new_in(parent: &Path) -> io::Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(PREFIX);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let root = builder.tempdir_in(parent)?;
        let lock = File::create_new(root.path().join(LOCK))?;
        // Some network file systems have no locks. Then only the cleanup after a crash is lost.
        let _ = lock.try_lock();
        Ok(Self { _lock: lock, root })
    }

    pub fn path(&self) -> &Path {
        self.root.path()
    }
}

/// Deletes the folders of servers that were killed. `min_age` protects a server that has created
/// its lock file but not locked it yet.
fn remove_abandoned(parent: &Path, min_age: Duration) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let is_ours = entry.file_name().to_string_lossy().starts_with(PREFIX)
            // Does not follow a link.
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_ours && is_abandoned(&entry.path().join(LOCK), min_age) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn is_abandoned(lock: &Path, min_age: Duration) -> bool {
    // Locking needs write access on some systems.
    let Ok(file) = File::options().write(true).open(lock) else {
        return false;
    };
    let old = file
        .metadata()
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|time| time.elapsed().is_ok_and(|age| age >= min_age));
    old && file.try_lock().is_ok()
}

/// The size of all files in a folder and its subfolders.
pub fn size(folder: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            Some(if metadata.is_dir() {
                size(&entry.path())
            } else {
                metadata.len()
            })
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_folders_without_a_server() {
        let parent = tempfile::tempdir().unwrap();
        let running = Folder::new_in(parent.path()).unwrap();
        let abandoned = parent.path().join("ciut-web-old");
        let other = parent.path().join("ciut-web-other");
        for folder in [&abandoned, &other] {
            fs::create_dir(folder).unwrap();
        }
        fs::write(abandoned.join(LOCK), "").unwrap();
        fs::write(abandoned.join("photo.jpg"), "data").unwrap();

        remove_abandoned(parent.path(), Duration::from_secs(60));
        assert!(abandoned.exists());
        remove_abandoned(parent.path(), Duration::ZERO);
        assert!(!abandoned.exists());
        assert!(running.path().exists());
        assert!(other.exists());
    }
}

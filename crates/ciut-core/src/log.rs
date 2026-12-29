use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::Write as _,
    panic::Location,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::SystemTime,
};

use crate::{Outcome, paths};

/// Two files of this size are the limit of 10 MB for all logs.
const MAX_FILE_BYTES: u64 = 5_000_000;
const CURRENT: &str = "ciut.log";
const PREVIOUS: &str = "ciut.old.log";

/// A value in the log. Text must be a constant from the source code, so a log cannot contain a
/// password, a file name, or a URL.
#[derive(Clone, Copy, Debug)]
pub enum LogValue {
    Text(&'static str),
    Number(u64),
}

/// Writes events to the log file. A log that cannot be written is ignored, because it must never
/// stop the work of the user.
pub struct Log(Option<Mutex<LogFile>>);

struct LogFile {
    folder: PathBuf,
    file: File,
    bytes: u64,
}

impl Log {
    /// Opens the log in its usual place.
    pub fn open() -> Self {
        match paths::log_folder() {
            Some(folder) => Self::open_in(&folder),
            None => Self::disabled(),
        }
    }

    pub fn open_in(folder: &Path) -> Self {
        Self(LogFile::open(folder).map(Mutex::new))
    }

    pub fn disabled() -> Self {
        Self(None)
    }

    pub fn event(&self, name: &'static str, values: &[(&'static str, LogValue)]) {
        let mut line = name.to_owned();
        for (key, value) in values {
            let _ = match value {
                LogValue::Text(text) => write!(line, " {key}={text}"),
                LogValue::Number(number) => write!(line, " {key}={number}"),
            };
        }
        self.write(&line);
    }

    /// Logs how a job ended. `action` is its name in the CLI, such as `compress`.
    pub fn outcome(&self, action: &'static str, outcome: &Outcome) {
        use LogValue::{Number, Text};
        let mut values = vec![("action", Text(action))];
        match outcome {
            Outcome::Done(report) => values.extend([
                ("result", Text("done")),
                ("input_bytes", Number(report.input_bytes)),
                ("output_bytes", Number(report.output_bytes())),
            ]),
            Outcome::NotSmaller { input_bytes, .. } => values.extend([
                ("result", Text("not_smaller")),
                ("input_bytes", Number(*input_bytes)),
            ]),
            Outcome::Cancelled => values.push(("result", Text("cancelled"))),
            Outcome::Failed(error) => {
                values.extend([("result", Text("failed")), ("error", Text(error.code()))]);
            }
        }
        self.event("job", &values);
    }

    /// Logs where a panic happened. Its message can contain data from a file, so it is left out.
    pub fn panic(&self, location: Option<&Location<'_>>) {
        match location {
            Some(at) => {
                let file = without_home(at.file());
                self.write(&format!("panic at={file}:{}", at.line()));
            }
            None => self.write("panic"),
        }
    }

    /// The last failed jobs and panics, oldest first.
    pub fn recent_problems(&self, max: usize) -> Vec<String> {
        let Some(file) = &self.0 else {
            return Vec::new();
        };
        let file = file.lock().unwrap_or_else(PoisonError::into_inner);
        let mut problems: Vec<String> = [PREVIOUS, CURRENT]
            .iter()
            .filter_map(|name| fs::read(file.folder.join(name)).ok())
            .flat_map(|text| {
                String::from_utf8_lossy(&text)
                    .lines()
                    .filter(|line| line.contains(" result=failed ") || line.contains(" panic"))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        problems.split_off(problems.len().saturating_sub(max))
    }

    fn write(&self, text: &str) {
        let Some(file) = &self.0 else { return };
        let time = humantime::format_rfc3339_seconds(SystemTime::now());
        file.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(&format!("{time} {text}\n"));
    }
}

/// Shortens the path of a dependency, such as `/home/me/.cargo/registry/src/x/png-1.0/src/a.rs`, to
/// `png-1.0/src/a.rs`. The start contains the user name of whoever built Ciut.
fn without_home(file: &str) -> String {
    let parts: Vec<&str> = file.split(['/', '\\']).collect();
    let start = match parts.iter().rposition(|part| *part == "src") {
        Some(src) => src.saturating_sub(1),
        None => parts.len() - 1,
    };
    parts[start..].join("/")
}

impl LogFile {
    fn open(folder: &Path) -> Option<Self> {
        fs::create_dir_all(folder).ok()?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join(CURRENT))
            .ok()?;
        let bytes = file.metadata().ok()?.len();
        Some(Self {
            folder: folder.to_owned(),
            file,
            bytes,
        })
    }

    fn write(&mut self, line: &str) {
        if self.bytes + line.len() as u64 > MAX_FILE_BYTES {
            // If another Ciut has the file open on Windows, this can fail. Then the line is lost,
            // because the size limit is more important.
            let current = self.folder.join(CURRENT);
            if fs::rename(&current, self.folder.join(PREVIOUS)).is_err() {
                return;
            }
            match Self::open(&self.folder) {
                Some(new) => *self = new,
                None => return,
            }
        }
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.bytes += line.len() as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_events() {
        let folder = tempfile::tempdir().unwrap();
        let log = Log::open_in(folder.path());
        log.event(
            "job",
            &[
                ("result", LogValue::Text("done")),
                ("input_bytes", LogValue::Number(5)),
            ],
        );
        let text = fs::read_to_string(folder.path().join(CURRENT)).unwrap();
        assert!(
            text.ends_with("Z job result=done input_bytes=5\n"),
            "{text}"
        );
    }

    #[test]
    fn stays_under_the_size_limit() {
        let folder = tempfile::tempdir().unwrap();
        let old = vec![b'x'; MAX_FILE_BYTES as usize];
        fs::write(folder.path().join(CURRENT), &old).unwrap();
        fs::write(folder.path().join(PREVIOUS), b"oldest").unwrap();
        Log::open_in(folder.path()).event("start", &[]);
        assert_eq!(fs::read(folder.path().join(PREVIOUS)).unwrap(), old);
        let current = fs::read_to_string(folder.path().join(CURRENT)).unwrap();
        assert!(current.ends_with("Z start\n"));
    }

    #[test]
    fn finds_recent_problems() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join(PREVIOUS),
            "a job result=failed error=io\n",
        )
        .unwrap();
        let log = Log::open_in(folder.path());
        log.event("start", &[]);
        log.panic(None);
        assert_eq!(log.recent_problems(9).len(), 2);
        assert!(log.recent_problems(1)[0].ends_with("Z panic"));
    }

    #[test]
    fn removes_the_home_folder_from_source_paths() {
        for path in [
            "/home/me/.cargo/registry/src/index-1/png-1.0/src/a.rs",
            r"C:\Users\me\.cargo\registry\src\index-1\png-1.0\src\a.rs",
        ] {
            assert_eq!(without_home(path), "png-1.0/src/a.rs");
        }
        assert_eq!(without_home("/home/me/build.rs"), "build.rs");
    }
}

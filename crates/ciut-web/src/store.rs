//! The files and jobs of a running server, and their limits.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use ciut_core::{
    Destination, Error, Event, EventKind, FileKind, JobId, Language, Log, Outcome, Preset, Queue,
    WebConfig,
    pdf::{Password, has_password, needs_password},
    safe_stem,
};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::{
    access::Access,
    action::Action,
    download::{LookUp, NewDownload},
    error::Refused,
    folder::{self, Folder},
};

/// How long files stay. The page tells the user about it.
const KEEP: Duration = Duration::from_secs(60 * 60);
/// Every sent file gets this name on the disk, and results are named after it.
const INPUT_STEM: &str = "input";
const MAX_NAME_CHARS: usize = 100;

type Result<T> = std::result::Result<T, Refused>;

pub struct App {
    pub access: Access,
    /// Declared before the folder, because the jobs must end before it is deleted.
    queue: Queue,
    shared: Arc<Shared>,
    folder: Folder,
    limits: WebConfig,
    preset: Preset,
    language: Language,
    /// `None` if the owner of the server did not allow downloads.
    look_up: Option<LookUp>,
}

/// What the queue changes too, from its own threads.
struct Shared {
    /// Never call [`Queue::cancel`] with this lock, because it sends an event at once.
    state: Mutex<State>,
    changed: watch::Sender<()>,
    log: Arc<Log>,
}

#[derive(Default)]
struct State {
    last_id: u64,
    files: BTreeMap<u64, Upload>,
    jobs: BTreeMap<u64, Job>,
    /// Size of all sent files, also of those that are not complete yet.
    upload_bytes: u64,
}

struct Upload {
    /// Only for people and for the names of downloads. Never a path.
    name: String,
    path: PathBuf,
    kind: FileKind,
    bytes: u64,
    added: Instant,
    protection: Protection,
}

/// The password of a PDF.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Protection {
    None,
    /// It opens without a password, but limits printing or copying.
    Limits,
    Password,
}

impl Protection {
    /// A damaged file has none, and the job then tells what is wrong.
    fn of(kind: FileKind, path: &Path) -> Self {
        if kind != FileKind::Pdf {
            Self::None
        } else if needs_password(path).unwrap_or(false) {
            Self::Password
        } else if has_password(path).unwrap_or(false) {
            Self::Limits
        } else {
            Self::None
        }
    }
}

struct Job {
    queued: JobId,
    /// Empty for a download.
    files: Vec<u64>,
    /// The name of the file, which may be gone when the job is done, or the title of the video.
    name: String,
    action: &'static str,
    folder: PathBuf,
    status: Status,
    percent: u8,
    warnings: Vec<String>,
    /// Size of its results, also while it runs.
    bytes: u64,
    /// Why the server cancelled it.
    over_limit: Option<Limit>,
}

impl Upload {
    fn actions(&self) -> Vec<&'static str> {
        let mut actions = Action::names_for(&self.path);
        actions.retain(|action| *action != "unlock-pdf" || self.protection != Protection::None);
        actions
    }
}

enum Status {
    Waiting,
    Running(Instant),
    Finished(Instant, End),
}

enum End {
    Done {
        input_bytes: u64,
        results: Vec<ResultFile>,
    },
    NotSmaller,
    Cancelled,
    Failed {
        code: &'static str,
        message: String,
        /// The smallest possible size, if the wanted one is not possible.
        smallest: Option<u64>,
    },
}

struct ResultFile {
    name: String,
    path: PathBuf,
    bytes: u64,
}

#[derive(Clone, Copy)]
enum Limit {
    Time,
    Storage,
}

impl State {
    fn new_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn used_bytes(&self) -> u64 {
        self.upload_bytes + self.jobs.values().map(|job| job.bytes).sum::<u64>()
    }

    fn is_in_use(&self, file: u64) -> bool {
        self.jobs
            .values()
            .any(|job| job.files.contains(&file) && !job.is_finished())
    }

    fn take_file(&mut self, id: u64) -> Option<PathBuf> {
        let file = self.files.remove(&id)?;
        self.upload_bytes -= file.bytes;
        file.path.parent().map(Path::to_owned)
    }
}

impl Job {
    fn is_finished(&self) -> bool {
        matches!(self.status, Status::Finished(..))
    }

    fn results(&self) -> &[ResultFile] {
        match &self.status {
            Status::Finished(_, End::Done { results, .. }) => results,
            _ => &[],
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn notify(&self) {
        self.changed.send_replace(());
    }

    fn on_event(&self, event: Event) {
        let mut state = self.lock();
        let Some(job) = state.jobs.values_mut().find(|job| job.queued == event.job) else {
            return;
        };
        match event.kind {
            EventKind::Started => job.status = Status::Running(Instant::now()),
            EventKind::Progress(percent) => job.percent = percent,
            EventKind::Speed(_) => return,
            EventKind::Warning(message) => job.warnings.push(message),
            EventKind::Finished(outcome) => {
                self.log.outcome(job.action, &outcome);
                let end = job.end(outcome);
                job.bytes = match &end {
                    End::Done { results, .. } => results.iter().map(|file| file.bytes).sum(),
                    _ => {
                        // Empty by now, but it could have many files if a process was killed.
                        let _ = fs::remove_dir_all(&job.folder);
                        0
                    }
                };
                job.status = Status::Finished(Instant::now(), end);
            }
        }
        drop(state);
        self.notify();
    }
}

impl Job {
    fn end(&self, outcome: Outcome) -> End {
        let failed = |code, message: &str| End::Failed {
            code,
            message: message.to_owned(),
            smallest: None,
        };
        match (outcome, self.over_limit) {
            (Outcome::Done(report), _) => End::Done {
                input_bytes: report.input_bytes,
                results: report
                    .outputs
                    .into_iter()
                    .map(|output| ResultFile {
                        name: self.result_name(&output.path),
                        path: output.path,
                        bytes: output.bytes,
                    })
                    .collect(),
            },
            (Outcome::NotSmaller { .. }, _) => End::NotSmaller,
            (Outcome::Cancelled, Some(Limit::Time)) => {
                failed("time_limit", "stopped, because it took too long")
            }
            (Outcome::Cancelled, Some(Limit::Storage)) => failed(
                "storage_full",
                "stopped, because there is no room for the result",
            ),
            (Outcome::Cancelled, None) => End::Cancelled,
            (Outcome::Failed(error), _) => End::Failed {
                code: error.code(),
                message: error.to_string(),
                smallest: match error {
                    Error::TargetNotReached { smallest } => Some(smallest),
                    _ => None,
                },
            },
        }
    }
}

impl App {
    pub fn new(
        access: Access,
        folder: Folder,
        limits: WebConfig,
        preset: Preset,
        language: Language,
        allow_download: bool,
        log: Arc<Log>,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            changed: watch::Sender::new(()),
            log,
        });
        let events = Arc::clone(&shared);
        Self {
            access,
            queue: Queue::new(limits.jobs, move |event| events.on_event(event)),
            shared,
            folder,
            limits,
            preset,
            language,
            look_up: allow_download.then(LookUp::default),
        }
    }

    /// Reports that [`App::snapshot`] has something new.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.shared.changed.subscribe()
    }

    /// Everything that the page shows.
    pub fn snapshot(&self) -> Value {
        let state = self.shared.lock();
        let files: Vec<Value> = state
            .files
            .iter()
            .map(|(id, file)| {
                json!({
                    "id": id,
                    "name": file.name,
                    "kind": format!("{:?}", file.kind).to_lowercase(),
                    "bytes": file.bytes,
                    "locked": file.protection == Protection::Password,
                    "actions": file.actions(),
                })
            })
            .collect();
        let jobs: Vec<Value> = state.jobs.iter().map(|(id, job)| job.json(*id)).collect();
        json!({
            "files": files,
            "jobs": jobs,
            "preset": self.preset.name(),
            "language": self.language.name(),
            "downloads": self.look_up.is_some(),
            "max_upload": self.limits.max_upload,
            "free": self.limits.max_storage.saturating_sub(state.used_bytes()),
        })
    }

    /// Prepares a file that the browser is about to send. `expected` is its size, or 0 if it is
    /// not known.
    pub fn receive(app: &Arc<Self>, name: &str, expected: u64) -> Result<Incoming> {
        // Some browsers send the path of the file on the computer of the user.
        let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
        let path = Path::new(name);
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let file_name = format!("{INPUT_STEM}.{extension}");
        // Knowing the kind also means that the extension is safe as a part of a path.
        let kind = FileKind::from_path(Path::new(&file_name))
            .filter(|_| !Action::names_for(Path::new(&file_name)).is_empty())
            .ok_or_else(|| {
                Refused::new(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "unsupported",
                    "this file type is not supported",
                )
            })?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let stem: String = safe_stem(&stem).chars().take(MAX_NAME_CHARS).collect();

        let mut state = app.shared.lock();
        app.check_room(&state, 0, expected)?;
        let id = state.new_id();
        drop(state);
        let folder = app.folder.path().join(format!("file-{id}"));
        fs::create_dir(&folder)?;
        Ok(Incoming {
            app: Arc::clone(app),
            id,
            name: format!("{stem}.{extension}"),
            path: folder.join(file_name),
            kind,
            bytes: 0,
            complete: false,
        })
    }

    fn check_room(&self, state: &State, received: u64, more: u64) -> Result<()> {
        if received.saturating_add(more) > self.limits.max_upload {
            return Err(Refused::too_large(self.limits.max_upload));
        }
        if state.used_bytes().saturating_add(more) > self.limits.max_storage {
            return Err(Refused::storage_full());
        }
        Ok(())
    }

    pub fn remove_file(&self, id: u64) -> Result<()> {
        let mut state = self.shared.lock();
        if state.is_in_use(id) {
            return Err(Refused::new(
                StatusCode::CONFLICT,
                "in_use",
                "a job still uses this file",
            ));
        }
        let folder = state.take_file(id).ok_or_else(Refused::not_found)?;
        drop(state);
        let _ = fs::remove_dir_all(folder);
        self.shared.notify();
        Ok(())
    }

    /// The first file gives the result its name.
    pub fn create_job(
        &self,
        files: Vec<u64>,
        action: &Action,
        password: Option<Password>,
    ) -> Result<u64> {
        let state = self.shared.lock();
        let inputs = files
            .iter()
            .map(|id| state.files.get(id))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(Refused::not_found)?;
        let name = inputs.first().ok_or_else(Refused::not_found)?.name.clone();
        let paths = inputs.iter().map(|file| file.path.clone()).collect();
        self.submit(state, files, name, action.id(), |folder| {
            action.job(paths, password, folder)
        })
    }

    pub fn create_download(&self, download: &NewDownload) -> Result<u64> {
        self.look_up()?;
        let title = download.title.chars().take(MAX_NAME_CHARS).collect();
        self.submit(
            self.shared.lock(),
            Vec::new(),
            title,
            "download",
            |folder| download.job(folder),
        )
    }

    /// Refuses if the owner of the server did not allow downloads.
    pub fn look_up(&self) -> Result<&LookUp> {
        self.look_up.as_ref().ok_or_else(|| {
            Refused::new(
                StatusCode::FORBIDDEN,
                "downloads_off",
                "downloads are off, start Ciut with --allow-download",
            )
        })
    }

    fn submit(
        &self,
        mut state: MutexGuard<'_, State>,
        files: Vec<u64>,
        name: String,
        action: &'static str,
        create: impl FnOnce(Destination) -> Result<ciut_core::Job>,
    ) -> Result<u64> {
        if self.queue.waiting() >= self.limits.queue {
            return Err(Refused::new(
                StatusCode::TOO_MANY_REQUESTS,
                "queue_full",
                "too many jobs are waiting, try again later",
            ));
        }
        let id = state.new_id();
        let folder = self.folder.path().join(format!("job-{id}"));
        let job = create(Destination::Folder(folder.clone()))?;
        // The lock is still held, so the first event finds the job.
        let job = Job {
            queued: self.queue.submit(job),
            files,
            name,
            action,
            folder,
            status: Status::Waiting,
            percent: 0,
            warnings: Vec::new(),
            bytes: 0,
            over_limit: None,
        };
        state.jobs.insert(id, job);
        drop(state);
        self.shared.notify();
        Ok(id)
    }

    pub fn cancel_job(&self, id: u64) -> Result<()> {
        let state = self.shared.lock();
        let queued = state.jobs.get(&id).ok_or_else(Refused::not_found)?.queued;
        drop(state);
        self.queue.cancel(queued);
        Ok(())
    }

    /// Deletes the results of a finished job.
    pub fn remove_job(&self, id: u64) -> Result<()> {
        let mut state = self.shared.lock();
        let job = state.jobs.get(&id).ok_or_else(Refused::not_found)?;
        if !job.is_finished() {
            return Err(Refused::new(
                StatusCode::CONFLICT,
                "in_use",
                "the job is still running",
            ));
        }
        let folder = job.folder.clone();
        state.jobs.remove(&id);
        drop(state);
        let _ = fs::remove_dir_all(folder);
        self.shared.notify();
        Ok(())
    }

    /// Name and path of one result.
    pub fn result(&self, job: u64, index: usize) -> Result<(String, PathBuf)> {
        let state = self.shared.lock();
        let result = state
            .jobs
            .get(&job)
            .and_then(|job| job.results().get(index))
            .ok_or_else(Refused::not_found)?;
        Ok((result.name.clone(), result.path.clone()))
    }

    pub fn archive_name(&self, job: u64) -> Result<String> {
        let state = self.shared.lock();
        let name = &state.jobs.get(&job).ok_or_else(Refused::not_found)?.name;
        let stem = name
            .rsplit_once('.')
            .map_or(name.as_str(), |(stem, _)| stem);
        Ok(format!("{}.zip", safe_stem(stem)))
    }

    /// Names and paths of all results, or only those of one job. Every name is different, also for
    /// systems that ignore upper and lower case.
    pub fn results(&self, job: Option<u64>) -> Vec<(String, PathBuf)> {
        let state = self.shared.lock();
        let mut taken = HashSet::new();
        state
            .jobs
            .iter()
            .filter(|(id, _)| job.is_none_or(|job| job == **id))
            .map(|(_, job)| job)
            .flat_map(Job::results)
            .map(|result| {
                let (stem, extension) = result.name.rsplit_once('.').unwrap_or((&result.name, ""));
                let mut name = result.name.clone();
                let mut number = 2;
                while !taken.insert(name.to_lowercase()) {
                    name = format!("{stem}-{number}.{extension}");
                    number += 1;
                }
                (name, result.path.clone())
            })
            .collect()
    }

    /// Deletes old files, and stops jobs that take too long or need too much space.
    pub fn check_limits(&self) {
        let running: Vec<(u64, PathBuf)> = self
            .shared
            .lock()
            .jobs
            .iter()
            .filter(|(_, job)| matches!(job.status, Status::Running(_)))
            .map(|(id, job)| (*id, job.folder.clone()))
            .collect();
        // Without the lock, because the disk can be slow.
        let sizes: Vec<(u64, u64)> = running
            .into_iter()
            .map(|(id, folder)| (id, folder::size(&folder)))
            .collect();

        let mut state = self.shared.lock();
        for (id, bytes) in sizes {
            if let Some(job) = state.jobs.get_mut(&id).filter(|job| !job.is_finished()) {
                job.bytes = bytes;
            }
        }
        let cancel = self.jobs_over_limit(&mut state);
        let expired = take_expired(&mut state, Instant::now());
        drop(state);

        for job in cancel {
            self.queue.cancel(job);
        }
        if !expired.is_empty() {
            for folder in expired {
                let _ = fs::remove_dir_all(folder);
            }
            self.shared.notify();
        }
    }

    fn jobs_over_limit(&self, state: &mut State) -> Vec<JobId> {
        let time = Duration::from_secs(60 * u64::from(self.limits.job_minutes.get()));
        let mut cancel = Vec::new();
        for job in state.jobs.values_mut() {
            if let Status::Running(started) = job.status
                && started.elapsed() > time
                && job.over_limit.is_none()
            {
                job.over_limit = Some(Limit::Time);
                cancel.push(job.queued);
            }
        }
        // One at a time: the others may fit once the largest one is gone.
        let is_stopping = state
            .jobs
            .values()
            .any(|job| job.over_limit.is_some() && !job.is_finished());
        if state.used_bytes() > self.limits.max_storage && !is_stopping {
            let running = state.jobs.values_mut().filter(|job| !job.is_finished());
            if let Some(job) = running.max_by_key(|job| job.bytes) {
                job.over_limit = Some(Limit::Storage);
                cancel.push(job.queued);
            }
        }
        cancel
    }
}

/// Removes everything that is older than [`KEEP`], and returns the folders to delete.
fn take_expired(state: &mut State, now: Instant) -> Vec<PathBuf> {
    let is_old = |time: Instant| now.saturating_duration_since(time) >= KEEP;
    let files: Vec<u64> = state
        .files
        .iter()
        .filter(|(id, file)| is_old(file.added) && !state.is_in_use(**id))
        .map(|(id, _)| *id)
        .collect();
    let mut folders: Vec<PathBuf> = files
        .into_iter()
        .filter_map(|id| state.take_file(id))
        .collect();
    state.jobs.retain(|_, job| {
        let old = matches!(job.status, Status::Finished(time, _) if is_old(time));
        if old {
            folders.push(job.folder.clone());
        }
        !old
    });
    folders
}

impl Job {
    fn result_name(&self, result: &Path) -> String {
        match self.files.is_empty() {
            false => name_after(&self.name, result),
            true => {
                let name = result.file_name().unwrap_or_default();
                name.to_string_lossy().into_owned()
            }
        }
    }

    fn json(&self, id: u64) -> Value {
        let mut value = json!({
            "id": id,
            "files": self.files,
            "name": self.name,
            "action": self.action,
            "warnings": self.warnings,
        });
        match &self.status {
            Status::Waiting => value["status"] = "waiting".into(),
            Status::Running(_) => {
                value["status"] = "running".into();
                value["percent"] = self.percent.into();
            }
            Status::Finished(_, End::NotSmaller) => value["status"] = "not_smaller".into(),
            Status::Finished(_, End::Cancelled) => value["status"] = "cancelled".into(),
            Status::Finished(
                _,
                End::Failed {
                    code,
                    message,
                    smallest,
                },
            ) => {
                value["status"] = "failed".into();
                value["error"] = json!({ "code": code, "message": message, "smallest": smallest });
            }
            Status::Finished(
                _,
                End::Done {
                    input_bytes,
                    results,
                },
            ) => {
                value["status"] = "done".into();
                value["input_bytes"] = (*input_bytes).into();
                value["results"] = results
                    .iter()
                    .map(|file| json!({ "name": file.name, "bytes": file.bytes }))
                    .collect();
            }
        }
        value
    }
}

/// `input-compressed.jpg` becomes `photo-compressed.jpg`.
fn name_after(input: &str, result: &Path) -> String {
    let result = result.file_name().unwrap_or_default().to_string_lossy();
    match (result.strip_prefix(INPUT_STEM), input.rsplit_once('.')) {
        (Some(rest), Some((stem, _))) => format!("{stem}{rest}"),
        _ => result.into_owned(),
    }
}

/// A file that the browser sends now. Dropping it deletes what has arrived, unless
/// [`Incoming::finish`] came first.
pub struct Incoming {
    app: Arc<App>,
    id: u64,
    name: String,
    path: PathBuf,
    kind: FileKind,
    bytes: u64,
    complete: bool,
}

impl Incoming {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reserves room for the next bytes. Call it before writing them.
    pub fn add(&mut self, bytes: u64) -> Result<()> {
        let mut state = self.app.shared.lock();
        self.app.check_room(&state, self.bytes, bytes)?;
        state.upload_bytes += bytes;
        self.bytes += bytes;
        Ok(())
    }

    /// Reads the file, so do not call it on a thread of the server.
    pub fn finish(mut self) -> Result<u64> {
        if self.bytes == 0 {
            return Err(Refused::new(
                StatusCode::BAD_REQUEST,
                "empty",
                "the file is empty",
            ));
        }
        let protection = Protection::of(self.kind, &self.path);
        self.complete = true;
        self.app.shared.lock().files.insert(
            self.id,
            Upload {
                name: std::mem::take(&mut self.name),
                path: self.path.clone(),
                kind: self.kind,
                bytes: self.bytes,
                added: Instant::now(),
                protection,
            },
        );
        self.app.shared.notify();
        Ok(self.id)
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if self.complete {
            return;
        }
        self.app.shared.lock().upload_bytes -= self.bytes;
        if let Some(folder) = self.path.parent() {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use ciut_core::compress;

    use super::*;

    #[test]
    fn names_results_after_the_sent_file() {
        let name = |input, result: &str| name_after(input, Path::new(result));
        assert_eq!(
            name("my.photo.jpg", "/tmp/job-1/input-compressed.jpg"),
            "my.photo-compressed.jpg"
        );
        assert_eq!(name("talk.mov", "input.mp4"), "talk.mp4");
    }

    #[test]
    fn deletes_old_files_that_no_job_uses() {
        let mut state = State::default();
        let added = Instant::now();
        for id in [1, 2] {
            let file = Upload {
                name: "a.jpg".into(),
                path: format!("/tmp/file-{id}/input.jpg").into(),
                kind: FileKind::Image,
                bytes: 10,
                added,
                protection: Protection::None,
            };
            state.files.insert(id, file);
            state.upload_bytes += 10;
        }
        // Only a queue can create the identifier of a job.
        let queue = Queue::new(std::num::NonZeroUsize::MIN, |_| {});
        let job = compress(
            "/tmp/missing.png".into(),
            Preset::default(),
            Destination::BesideInput,
        )
        .unwrap();
        let job = Job {
            queued: queue.submit(job),
            files: vec![2],
            name: "a.jpg".into(),
            action: "compress",
            folder: "/tmp/job-3".into(),
            status: Status::Running(added),
            percent: 0,
            warnings: Vec::new(),
            bytes: 0,
            over_limit: None,
        };
        state.jobs.insert(3, job);

        assert!(take_expired(&mut state, added + KEEP / 2).is_empty());
        let expired = take_expired(&mut state, added + KEEP);
        assert_eq!(expired, [Path::new("/tmp/file-1")]);
        assert_eq!(state.upload_bytes, 10);

        state.jobs.get_mut(&3).unwrap().status = Status::Finished(added, End::Cancelled);
        let expired = take_expired(&mut state, added + KEEP);
        assert_eq!(expired, [Path::new("/tmp/file-2"), Path::new("/tmp/job-3")]);
        assert!(state.files.is_empty() && state.jobs.is_empty());
    }
}

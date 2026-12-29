use std::{
    collections::HashMap,
    fs,
    io::Write,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    thread,
    time::Duration,
};

use ciut_core::{
    Context, Destination, Error, EventKind, Job, JobId, Outcome, OutputFile, Queue, Report, Result,
    Task,
};
use tempfile::TempDir;

/// Runs a closure as a task.
struct Run<F>(F);

impl<F> Task for Run<F>
where
    F: Fn(&Context<'_>) -> Result<Vec<OutputFile>> + Send + 'static,
{
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        (self.0)(cx)
    }
}

/// Gives a closure the type that `Run` needs.
fn task<F>(run: F) -> Run<F>
where
    F: Fn(&Context<'_>) -> Result<Vec<OutputFile>> + Send + 'static,
{
    Run(run)
}

/// A task that writes `content` next to the input.
fn write(content: &'static [u8]) -> impl Task {
    task(move |cx| {
        let mut file = cx.create("compressed", "jpg")?;
        file.write_all(content)?;
        Ok(vec![file])
    })
}

/// A task that runs until it is cancelled.
fn endless() -> impl Task {
    task(|cx| {
        let mut file = cx.create("compressed", "jpg")?;
        file.write_all(b"half")?;
        cx.progress(0.5);
        loop {
            cx.check_cancelled()?;
            thread::sleep(Duration::from_millis(1));
        }
    })
}

fn queue(workers: usize) -> (Queue, Receiver<ciut_core::Event>) {
    let (sender, events) = channel();
    let workers = NonZeroUsize::new(workers).unwrap();
    let queue = Queue::new(workers, move |event| {
        let _ = sender.send(event);
    });
    (queue, events)
}

fn run_all(jobs: Vec<Job>) -> Vec<Outcome> {
    let (queue, events) = queue(4);
    let ids: Vec<JobId> = jobs.into_iter().map(|job| queue.submit(job)).collect();
    let mut outcomes = HashMap::new();
    while outcomes.len() < ids.len() {
        let event = events.recv_timeout(Duration::from_secs(10)).unwrap();
        if let EventKind::Finished(outcome) = event.kind {
            assert!(outcomes.insert(event.job, outcome).is_none());
        }
    }
    ids.iter().map(|id| outcomes.remove(id).unwrap()).collect()
}

fn run(job: Job) -> Outcome {
    run_all(vec![job]).pop().unwrap()
}

fn done(outcome: Outcome) -> Report {
    match outcome {
        Outcome::Done(report) => report,
        other => panic!("expected a result, got {other:?}"),
    }
}

/// A folder with one 8-byte input.
fn folder() -> (TempDir, PathBuf) {
    let folder = TempDir::new().unwrap();
    let input = folder.path().join("photo.jpg");
    fs::write(&input, b"original").unwrap();
    (folder, input)
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn saves_beside_the_input_and_never_overwrites() {
    let (folder, input) = folder();
    let jobs = (0..8)
        .map(|_| Job::new(write(b"new"), vec![input.clone()], Destination::BesideInput))
        .collect();
    for outcome in run_all(jobs) {
        let report = done(outcome);
        assert_eq!((report.input_bytes, report.output_bytes()), (8, 3));
        assert_eq!(report.saved_percent(), 62.5);
    }
    let mut expected = vec!["photo-compressed.jpg".to_owned(), "photo.jpg".to_owned()];
    expected.extend((2..=8).map(|n| format!("photo-compressed-{n}.jpg")));
    expected.sort();
    assert_eq!(names(folder.path()), expected);
    assert_eq!(fs::read(&input).unwrap(), b"original");
}

#[test]
fn saves_in_a_new_folder() {
    let (folder, input) = folder();
    let out = folder.path().join("a/b");
    let job = Job::new(write(b"new"), vec![input], Destination::Folder(out.clone()));
    let report = done(run(job));
    assert_eq!(report.outputs[0].path, out.join("photo-compressed.jpg"));
}

#[test]
fn refuses_an_exact_name_that_exists() {
    let (folder, input) = folder();
    let destination = Destination::File(input.clone());
    let outcome = run(Job::new(write(b"new"), vec![input.clone()], destination));
    assert!(matches!(outcome, Outcome::Failed(Error::OutputExists)));

    // The name is taken while the job runs.
    let target = folder.path().join("late.jpg");
    let late = target.clone();
    let job = task(move |cx| {
        let mut file = cx.create("compressed", "jpg")?;
        file.write_all(b"new")?;
        fs::write(&late, b"someone else")?;
        Ok(vec![file])
    });
    let outcome = run(Job::new(
        job,
        vec![input],
        Destination::File(target.clone()),
    ));
    assert!(matches!(outcome, Outcome::Failed(Error::OutputExists)));
    assert_eq!(fs::read(&target).unwrap(), b"someone else");
    assert_eq!(names(folder.path()), ["late.jpg", "photo.jpg"]);
}

#[test]
fn discards_a_result_that_is_not_smaller() {
    let (folder, input) = folder();
    let job = Job::new(write(b"12345678"), vec![input], Destination::BesideInput);
    assert!(matches!(
        run(job.only_if_smaller()),
        Outcome::NotSmaller {
            input_bytes: 8,
            result_bytes: 8
        }
    ));
    assert_eq!(names(folder.path()), ["photo.jpg"]);
}

#[test]
fn replaces_the_input_only_when_asked() {
    let (folder, input) = folder();
    let job = Job::new(write(b"new"), vec![input.clone()], Destination::InPlace);
    done(run(job));
    assert_eq!(fs::read(&input).unwrap(), b"new");
    assert_eq!(names(folder.path()), ["photo.jpg"]);
}

#[test]
fn keeps_an_input_that_changed_or_would_change_type() {
    let (folder, input) = folder();
    let path = input.clone();
    let job = task(move |cx| {
        let mut file = cx.create("compressed", "jpg")?;
        file.write_all(b"new")?;
        fs::write(&path, b"edited by the user")?;
        Ok(vec![file])
    });
    let outcome = run(Job::new(job, vec![input.clone()], Destination::InPlace));
    assert!(matches!(outcome, Outcome::Failed(Error::InputChanged)));

    let job = task(|cx| Ok(vec![cx.create("converted", "png")?]));
    let outcome = run(Job::new(job, vec![input.clone()], Destination::InPlace));
    assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));

    let job = task(|cx| {
        let mut files = vec![cx.create("a", "jpg")?, cx.create("b", "jpg")?];
        for file in &mut files {
            file.write_all(b"new")?;
        }
        Ok(files)
    });
    let outcome = run(Job::new(job, vec![input.clone()], Destination::InPlace));
    assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));

    assert_eq!(fs::read(&input).unwrap(), b"edited by the user");
    assert_eq!(names(folder.path()), ["photo.jpg"]);
}

#[test]
fn one_failure_does_not_stop_other_jobs() {
    let (folder, input) = folder();
    let job = |task| Job::new(task, vec![input.clone()], Destination::BesideInput);
    let broken = |cx: &Context<'_>| -> Result<Vec<OutputFile>> {
        let mut file = cx.create("compressed", "jpg")?;
        file.write_all(b"half")?;
        panic!("engine bug");
    };
    let missing = Job::new(
        write(b"new"),
        vec![folder.path().join("missing.jpg")],
        Destination::BesideInput,
    );
    let empty = Job::new(write(b""), vec![input.clone()], Destination::BesideInput);
    let good = Job::new(write(b"new"), vec![input.clone()], Destination::BesideInput);
    let outcomes = run_all(vec![job(task(broken)), missing, empty, good]);
    assert!(matches!(outcomes[0], Outcome::Failed(Error::Crashed)));
    assert!(matches!(outcomes[1], Outcome::Failed(Error::Io(_))));
    assert!(matches!(outcomes[2], Outcome::Failed(Error::Failed(_))));
    assert!(matches!(outcomes[3], Outcome::Done(_)));
    assert_eq!(names(folder.path()), ["photo-compressed.jpg", "photo.jpg"]);
}

#[test]
fn cancels_running_and_waiting_jobs() {
    let (folder, input) = folder();
    let (queue, events) = queue(1);
    let submit = || {
        let inputs = vec![input.clone()];
        queue.submit(Job::new(endless(), inputs, Destination::BesideInput))
    };
    let (running, waiting) = (submit(), submit());
    let next = || events.recv_timeout(Duration::from_secs(10)).unwrap();

    assert!(matches!(next().kind, EventKind::Started));
    assert!(matches!(next().kind, EventKind::Progress(50)));
    assert_eq!((queue.running(), queue.waiting()), (1, 1));

    for id in [waiting, running] {
        queue.cancel(id);
        let event = next();
        assert_eq!(event.job, id);
        assert!(matches!(
            event.kind,
            EventKind::Finished(Outcome::Cancelled)
        ));
    }
    assert_eq!(names(folder.path()), ["photo.jpg"]);
}

#[test]
fn dropping_the_queue_cleans_up() {
    let (folder, input) = folder();
    let (queue, events) = queue(1);
    queue.submit(Job::new(endless(), vec![input], Destination::BesideInput));
    events.recv_timeout(Duration::from_secs(10)).unwrap();
    drop(queue);
    assert!(matches!(
        events.iter().last().unwrap().kind,
        EventKind::Finished(Outcome::Cancelled)
    ));
    assert_eq!(names(folder.path()), ["photo.jpg"]);
}

#[test]
fn saves_many_outputs_with_their_own_names() {
    let folder = TempDir::new().unwrap();
    let job = task(|cx| {
        ["../title: one", "two"]
            .iter()
            .map(|stem| {
                let mut file = cx.create_named(stem, "mp4")?;
                file.write_all(b"video")?;
                Ok(file)
            })
            .collect()
    });
    let destination = Destination::Folder(folder.path().to_owned());
    done(run(Job::new(job, vec![], destination)));
    assert_eq!(names(folder.path()), ["_title_ one.mp4", "two.mp4"]);
}

#[test]
fn shortens_a_name_that_would_be_too_long() {
    let folder = TempDir::new().unwrap();
    let input = folder.path().join(format!("{}.jpg", "a".repeat(250)));
    fs::write(&input, b"original").unwrap();
    for _ in 0..2 {
        let inputs = vec![input.clone()];
        done(run(Job::new(
            write(b"new"),
            inputs,
            Destination::BesideInput,
        )));
    }
    assert_eq!(names(folder.path()).len(), 3);
}

#[cfg(unix)]
#[test]
fn keeps_private_files_private_and_follows_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let (folder, input) = folder();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&input, fs::Permissions::from_mode(0o600)).unwrap();
    let job = Job::new(write(b"new"), vec![input.clone()], Destination::BesideInput);
    assert_eq!(mode(&done(run(job)).outputs[0].path), 0o600);

    fs::set_permissions(&input, fs::Permissions::from_mode(0o640)).unwrap();
    let link = folder.path().join("link.jpg");
    symlink(&input, &link).unwrap();
    done(run(Job::new(
        write(b"new"),
        vec![link.clone()],
        Destination::InPlace,
    )));
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(fs::read(&input).unwrap(), b"new");
    assert_eq!(mode(&input), 0o640);
}

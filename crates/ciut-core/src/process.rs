//! Runs a program that the user installed, such as FFmpeg or yt-dlp.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::{Command, ExitStatus, Stdio},
    sync::mpsc::{RecvTimeoutError, sync_channel},
    thread,
    time::Duration,
};

use process_wrap::std::{ChildWrapper, CommandWrap};

use crate::{CancelToken, Error, Result};

const POLL: Duration = Duration::from_millis(50);
/// Programs can print a lot of messages, but only the last ones explain a failure.
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// Stops a program that never ends its line from filling the memory.
const MAX_LINE_BYTES: u64 = 64 * 1024 * 1024;

/// How a program ended. A failure is not an [`Error`], because each program has its own meaning
/// for exit codes.
#[derive(Debug)]
pub(crate) struct Exit {
    pub status: ExitStatus,
    /// The end of what the program printed to stderr. It can contain file names and URLs, so it
    /// must never be logged.
    pub stderr: String,
}

// The FFmpeg engine will use this.
#[allow(dead_code)]
/// Runs a program without input and calls `on_line` for each line that it prints to stdout.
///
/// Stops the program, and all programs that it started, if the job is cancelled. Returns an
/// [`Error::Io`] of the kind `NotFound` if the program does not exist.
pub(crate) fn run(
    command: Command,
    cancel: &CancelToken,
    mut on_line: impl FnMut(&str),
) -> Result<Exit> {
    run_with_input(command, Vec::new(), cancel, |line| {
        on_line(line);
        Ok(())
    })
}

/// Like [`run`], but sends `input` to stdin first. An error from `on_line` stops the program.
pub(crate) fn run_with_input(
    mut command: Command,
    input: Vec<u8>,
    cancel: &CancelToken,
    mut on_line: impl FnMut(&str) -> Result<()>,
) -> Result<Exit> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    command
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut command = CommandWrap::from(command);
    // yt-dlp starts FFmpeg, and its Windows version is two processes. Stop them all together.
    #[cfg(unix)]
    command.wrap(process_wrap::std::ProcessGroup::leader());
    #[cfg(windows)]
    command.wrap(process_wrap::std::JobObject);
    let mut child = Running(command.spawn()?);

    if let Some(mut stdin) = child.0.stdin().take() {
        // On its own thread, because a program that does not read would block this one.
        thread::spawn(move || stdin.write_all(&input));
    }
    let stderr = child.0.stderr().take().ok_or_else(closed)?;
    let stderr = thread::spawn(move || read_end(stderr));
    let stdout = child.0.stdout().take().ok_or_else(closed)?;
    let (sender, lines) = sync_channel(64);
    thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        let mut line = Vec::new();
        while matches!(
            stdout.by_ref().take(MAX_LINE_BYTES).read_until(b'\n', &mut line),
            Ok(read) if read > 0
        ) {
            if sender.send(std::mem::take(&mut line)).is_err() {
                break;
            }
        }
    });

    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        match lines.recv_timeout(POLL) {
            Ok(line) => on_line(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']))?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // The program closed stdout, which usually means that it is about to end.
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        thread::sleep(Duration::from_millis(5));
    };
    Ok(Exit {
        status,
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn closed() -> io::Error {
    io::ErrorKind::BrokenPipe.into()
}

/// Stops the program when it goes out of scope, also after an error or a panic.
struct Running(Box<dyn ChildWrapper>);

impl Drop for Running {
    fn drop(&mut self) {
        // Its files can only be deleted on Windows after it ended, so this waits too.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
    }
}

fn read_end(mut stderr: impl Read) -> String {
    let mut end = Vec::new();
    let mut buffer = [0; 8192];
    while let Ok(read @ 1..) = stderr.read(&mut buffer) {
        end.extend_from_slice(&buffer[..read]);
        if end.len() > 2 * MAX_STDERR_BYTES {
            end.drain(..end.len() - MAX_STDERR_BYTES);
        }
    }
    let start = end.len().saturating_sub(MAX_STDERR_BYTES);
    String::from_utf8_lossy(&end[start..]).into_owned()
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn runs_and_stops_programs() {
        let shell = |script: &str| {
            let mut command = Command::new("cmd");
            command.args(["/c", script]);
            command
        };
        let mut lines = Vec::new();
        let cancel = CancelToken::default();
        let exit = run(shell("echo one& exit 3"), &cancel, |line| {
            lines.push(line.to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["one"]);
        assert_eq!(exit.status.code(), Some(3));

        let started = Instant::now();
        let result = run_with_input(
            shell("echo ready& cmd /c ping -n 20 127.0.0.1"),
            Vec::new(),
            &cancel,
            |_| {
                cancel.cancel();
                Ok(())
            },
        );
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, time::Instant};

    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn returns_lines_and_the_exit_code() {
        let mut lines = Vec::new();
        let exit = run(
            shell("echo one; echo two; echo problem >&2; exit 3"),
            &CancelToken::default(),
            |line| lines.push(line.to_owned()),
        )
        .unwrap();
        assert_eq!(lines, ["one", "two"]);
        assert_eq!(exit.status.code(), Some(3));
        assert_eq!(exit.stderr, "problem\n");
    }

    #[test]
    fn does_not_block_on_much_stderr() {
        let exit = run(
            shell("head -c 1000000 /dev/zero | tr '\\0' x >&2; printf end >&2"),
            &CancelToken::default(),
            |_| {},
        )
        .unwrap();
        assert_eq!(exit.stderr.len(), MAX_STDERR_BYTES);
        assert!(exit.stderr.ends_with("xend"));
    }

    #[test]
    fn sends_input() {
        let mut lines = Vec::new();
        run_with_input(
            shell("cat"),
            b"hello\n".to_vec(),
            &CancelToken::default(),
            |line| {
                lines.push(line.to_owned());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(lines, ["hello"]);
    }

    #[test]
    fn stops_the_whole_process_tree() {
        let folder = tempfile::tempdir().unwrap();
        let late = folder.path().join("late");
        let cancel = CancelToken::default();
        let started = Instant::now();
        let result = run(
            shell(&format!(
                "(sleep 1; touch '{}') & echo ready; wait",
                late.display()
            )),
            &cancel,
            |_| cancel.cancel(),
        );
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(started.elapsed() < Duration::from_millis(900));
        thread::sleep(Duration::from_millis(1200));
        assert!(!fs::exists(late).unwrap());
    }

    #[test]
    fn reports_a_missing_program() {
        let result = run(
            Command::new("ciut-no-such-program"),
            &CancelToken::default(),
            |_| {},
        );
        assert!(matches!(result, Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound));
    }
}

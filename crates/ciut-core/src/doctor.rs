//! Finds the optional programs that the user installs, and tells how to install the others.

use std::{
    env,
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// For video and audio.
    Ffmpeg,
    /// For downloads.
    YtDlp,
    /// The JavaScript runtime that yt-dlp uses for some sites, unless the user configured another.
    Deno,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolState {
    Ready { version: String },
    TooOld { version: String },
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCheck {
    pub tool: Tool,
    pub state: ToolState,
}

/// Checks all programs. This starts them, so it can take a second.
pub fn check_tools() -> Vec<ToolCheck> {
    let checks = Tool::ALL.map(|tool| (tool, thread::spawn(move || tool.check())));
    checks
        .into_iter()
        .map(|(tool, check)| ToolCheck {
            tool,
            state: check.join().unwrap_or(ToolState::Missing),
        })
        .collect()
}

impl Tool {
    pub const ALL: [Self; 3] = [Self::Ffmpeg, Self::YtDlp, Self::Deno];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "FFmpeg",
            Self::YtDlp => "yt-dlp",
            Self::Deno => "Deno",
        }
    }

    pub fn check(self) -> ToolState {
        let (program, argument) = match self {
            Self::Ffmpeg => ("ffmpeg", "-version"),
            Self::YtDlp => ("yt-dlp", "--version"),
            Self::Deno => ("deno", "--version"),
        };
        let Some(version) = first_line(program, argument).and_then(|line| find_version(&line))
        else {
            return ToolState::Missing;
        };
        // yt-dlp does not accept older versions.
        if self == Self::Deno && numbers(&version) < vec![2, 3] {
            return ToolState::TooOld { version };
        }
        ToolState::Ready { version }
    }

    /// A command that installs the newest version on this computer, or a page that explains it.
    pub fn install_hint(self) -> &'static str {
        if cfg!(windows) {
            return match self {
                Self::Ffmpeg => "winget install Gyan.FFmpeg",
                Self::YtDlp => "winget install yt-dlp.yt-dlp",
                Self::Deno => "winget install DenoLand.Deno",
            };
        }
        if cfg!(target_os = "macos") {
            return match self {
                Self::Ffmpeg => "brew install ffmpeg",
                Self::YtDlp => "brew install yt-dlp",
                Self::Deno => "brew install deno",
            };
        }
        self.install_hint_linux(is_on_path)
    }

    fn install_hint_linux(self, has: impl Fn(&str) -> bool) -> &'static str {
        match self {
            Self::Ffmpeg if has("apt") => "sudo apt install ffmpeg",
            Self::Ffmpeg if has("dnf") => "sudo dnf install ffmpeg-free",
            Self::Ffmpeg if has("pacman") => "sudo pacman -S ffmpeg",
            Self::Ffmpeg if has("zypper") => "sudo zypper install ffmpeg",
            Self::Ffmpeg if has("apk") => "sudo apk add ffmpeg",
            Self::Ffmpeg => "https://ffmpeg.org/download.html",
            Self::YtDlp if has("pacman") => "sudo pacman -S yt-dlp",
            // The packages of most other distributions are too old for many sites.
            Self::YtDlp => "pipx install \"yt-dlp[default]\"",
            Self::Deno if has("pacman") => "sudo pacman -S deno",
            Self::Deno => "curl -fsSL https://deno.land/install.sh | sh",
        }
    }
}

fn is_on_path(program: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|folder| folder.join(program).is_file()))
}

/// The first line that a program prints, or `None` if it is missing, fails, or hangs.
fn first_line(program: &str, argument: &str) -> Option<String> {
    let mut child = Command::new(program)
        .arg(argument)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    // The output of these commands fits in the pipe, so the program does not wait for a reader.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < TIMEOUT => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut output = Vec::new();
    child.stdout.take()?.read_to_end(&mut output).ok()?;
    let output = String::from_utf8_lossy(&output);
    status
        .success()
        .then(|| output.lines().next())?
        .map(str::to_owned)
}

/// The version in a line such as `ffmpeg version n7.1 Copyright` or `2026.01.31`.
fn find_version(line: &str) -> Option<String> {
    line.split_whitespace()
        .find(|word| word.contains(|c: char| c.is_ascii_digit()))
        .map(|word| word.chars().filter(|c| !c.is_control()).collect())
}

fn numbers(version: &str) -> Vec<u32> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_versions() {
        let version = |line| find_version(line).unwrap();
        assert_eq!(
            version("ffmpeg version n7.1-3 Copyright (c) 2000"),
            "n7.1-3"
        );
        assert_eq!(version("2026.01.31"), "2026.01.31");
        assert_eq!(version("deno 2.5.1 (stable, release)"), "2.5.1");
        assert_eq!(find_version("no version"), None);
        assert!(numbers("2.10.0") > vec![2, 3]);
        assert!(numbers("2.3.0") >= vec![2, 3]);
        assert!(numbers("1.46.3") < vec![2, 3]);
    }

    #[test]
    fn suggests_a_command_for_the_package_manager() {
        let fedora = |name: &str| name == "dnf";
        assert_eq!(
            Tool::Ffmpeg.install_hint_linux(fedora),
            "sudo dnf install ffmpeg-free"
        );
        assert!(Tool::YtDlp.install_hint_linux(fedora).starts_with("pipx"));
    }

    #[test]
    fn reports_a_missing_program() {
        assert_eq!(first_line("ciut-no-such-program", "--version"), None);
    }
}

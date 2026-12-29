//! Starts yt-dlp.

use std::{io, process::Command};

use super::{DownloadError, Source, public::PublicProxy};
use crate::{CancelToken, Error, Result, Tool, process};

/// Runs yt-dlp with these arguments for one source.
///
/// The address goes through stdin. There it cannot become an option, and other users of the
/// computer do not see it in the list of processes.
pub(super) fn run(
    mut command: Command,
    source: &Source,
    cancel: &CancelToken,
    on_line: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    command
        // The configuration of the user can change the output, use cookies, or run commands.
        .arg("--ignore-config")
        // A video that is part of a playlist means only the video.
        .arg("--no-playlist")
        .args(["--socket-timeout", "30"])
        .args(["--batch-file", "-"]);
    if let Some(item) = source.item {
        command.arg(format!("--playlist-items={item}"));
    }
    let proxy = if source.public_only {
        Some(PublicProxy::start()?)
    } else {
        None
    };
    if let Some(proxy) = &proxy {
        proxy.set_up(&mut command);
    }
    let input = format!("{}\n", source.url.as_str()).into_bytes();
    let exit =
        process::run_with_input(command, input, cancel, on_line).map_err(|error| match error {
            Error::Io(error) if error.kind() == io::ErrorKind::NotFound => {
                Error::EngineMissing(Tool::YtDlp)
            }
            error => error,
        })?;
    if exit.status.success() {
        Ok(())
    } else if proxy.is_some_and(|proxy| proxy.has_refused()) {
        Err(DownloadError::NotPublic.into())
    } else {
        Err(DownloadError::from_stderr(&exit.stderr).into())
    }
}

pub(super) fn command() -> Command {
    Command::new("yt-dlp")
}

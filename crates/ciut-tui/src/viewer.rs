//! Opens files and folders in the program that the system has for them.

use std::{io, path::Path};

/// Waits until the system has started the program, or knows that it cannot. On Linux this can take
/// until the user closes the program, so call it on its own thread.
#[cfg(unix)]
pub fn open(path: &Path) -> io::Result<()> {
    use std::{
        env,
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };

    // Without a desktop, `xdg-open` may start a browser inside this terminal.
    let desktop = ["DISPLAY", "WAYLAND_DISPLAY", "WSL_DISTRO_NAME"];
    let has = |name: &&str| env::var_os(name).is_some_and(|value| !value.is_empty());
    if cfg!(not(target_os = "macos")) && !desktop.iter().any(has) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let start = |mut command: Command| -> io::Result<()> {
        // Its output must not get on the screen, and Ctrl+C or a closed terminal must not stop it.
        let status = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .status()?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| io::ErrorKind::Other.into())
    };
    let mut result = Err(io::ErrorKind::NotFound.into());
    for command in open::commands(path) {
        result = start(command);
        if result.is_ok() {
            break;
        }
    }
    result
}

#[cfg(windows)]
pub fn open(path: &Path) -> io::Result<()> {
    open::that_detached(path)
}

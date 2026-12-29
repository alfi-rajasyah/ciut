use std::{
    env,
    path::{Path, PathBuf},
};

/// The configuration file, or `None` if the system does not name a home folder.
pub fn config_file() -> Option<PathBuf> {
    Some(config_folder()?.join("config.toml"))
}

#[cfg(target_os = "macos")]
fn config_folder() -> Option<PathBuf> {
    Some(env::home_dir()?.join("Library/Application Support/ciut"))
}

#[cfg(target_os = "macos")]
pub(crate) fn log_folder() -> Option<PathBuf> {
    Some(env::home_dir()?.join("Library/Logs/ciut"))
}

#[cfg(windows)]
fn config_folder() -> Option<PathBuf> {
    Some(absolute("APPDATA")?.join("ciut"))
}

#[cfg(windows)]
pub(crate) fn log_folder() -> Option<PathBuf> {
    Some(absolute("LOCALAPPDATA")?.join("ciut").join("logs"))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn config_folder() -> Option<PathBuf> {
    let base = absolute("XDG_CONFIG_HOME").or_else(|| Some(env::home_dir()?.join(".config")))?;
    Some(base.join("ciut"))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn log_folder() -> Option<PathBuf> {
    let base =
        absolute("XDG_STATE_HOME").or_else(|| Some(env::home_dir()?.join(".local/state")))?;
    Some(base.join("ciut"))
}

/// The XDG specification says that relative paths must be ignored.
#[cfg(not(target_os = "macos"))]
fn absolute(variable: &str) -> Option<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Replaces a leading `~` with the home folder.
pub(crate) fn expand_home(path: &Path) -> Option<PathBuf> {
    match path.strip_prefix("~") {
        Ok(rest) => Some(env::home_dir()?.join(rest)),
        Err(_) => Some(path.to_owned()),
    }
}

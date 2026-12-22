//! moira's own folders, and the runtime folder.

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

/// The folder for what the user chose.
pub fn config_dir() -> Option<PathBuf> {
    dir("XDG_CONFIG_HOME", ".config")
}

/// The folder for what moira has to remember.
pub fn state_dir() -> Option<PathBuf> {
    dir("XDG_STATE_HOME", ".local/state")
}

/// The folder for what moira can read again elsewhere.
pub fn cache_dir() -> Option<PathBuf> {
    dir("XDG_CACHE_HOME", ".cache")
}

/// The user's runtime folder, which moira shares with other programs. It is found
/// as `rex` does.
pub fn runtime_base() -> io::Result<PathBuf> {
    match env::var_os("XDG_RUNTIME_DIR") {
        Some(folder) if !folder.is_empty() => Ok(folder.into()),
        _ => {
            let user = fs::metadata("/proc/self").map_err(|error| {
                let message = format!("can't find the runtime folder: {error}");
                io::Error::new(error.kind(), message)
            })?;
            Ok(PathBuf::from(format!("/run/user/{}", user.uid())))
        }
    }
}

/// moira's folder below `variable`, or below `fallback` in the home folder. As
/// the XDG spec asks, a relative path counts as unset.
fn dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    let base = absolute(variable).or_else(|| Some(home()?.join(fallback)))?;
    Some(base.join("moira"))
}

/// The user's home folder.
pub fn home() -> Option<PathBuf> {
    absolute("HOME")
}

fn absolute(variable: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env::var_os(variable)?);
    path.is_absolute().then_some(path)
}

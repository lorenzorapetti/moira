//! moira's own folders.

use std::env;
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

/// moira's folder below `variable`, or below `fallback` in the home folder. As
/// the XDG spec asks, a relative path counts as unset.
fn dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = absolute(variable).or_else(|| Some(absolute("HOME")?.join(fallback)))?;
    Some(base.join("moira"))
}

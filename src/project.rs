//! Which repo is which Project.

use std::path::{self, Path};

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::process;
use crate::state::State;

/// The path that identifies the Project `folder` is in: its main worktree, or
/// the repo itself if it is bare. None outside a repo.
pub fn main_worktree(folder: &Path) -> Result<Option<String>, String> {
    let list = match git(folder, &["worktree", "list", "--porcelain", "-z"]) {
        Err(message) if message.contains("not a git repository") => return Ok(None),
        list => list?,
    };
    // git lists the main worktree first. An empty field ends its entry.
    let mut fields = list.split('\0').take_while(|field| !field.is_empty());
    let path = fields
        .next()
        .and_then(|field| field.strip_prefix("worktree "))
        .ok_or("can't read the output of `git worktree list`")?;
    if fields.any(|field| field == "bare") {
        return Ok(Some(path.to_owned()));
    }
    // In a submodule that was the repo's folder inside `.git/modules`.
    let path = git(Path::new(path), &["rev-parse", "--show-toplevel"])?;
    Ok(Some(path.strip_suffix('\n').unwrap_or(&path).to_owned()))
}

/// Whether the main worktree at `path` is still there. A folder left without
/// its repo doesn't count: git would find a repo around it.
pub fn exists(path: &Path) -> bool {
    path.join(".git").exists() || path.join("HEAD").exists()
}

/// A Project's name: the one in the config, or else its folder's.
pub fn name<'a>(config: &'a Config, path: &'a str) -> &'a str {
    let folder = || Path::new(path).file_name()?.to_str();
    config.project_name(path).or_else(folder).unwrap_or(path)
}

/// Finds the Project a `--project` argument means, by name or else by path.
pub fn find<'a>(config: &Config, state: &'a State, argument: &str) -> Result<&'a str, Error> {
    let paths = || state.projects.keys().map(String::as_str);
    let named: Vec<_> = paths()
        .filter(|path| name(config, path) == argument)
        .collect();
    match named[..] {
        [path] => return Ok(path),
        [] => {}
        _ => {
            let message = format!(
                "several Projects are named {argument}, use a path: {}",
                named.join(", ")
            );
            return Err(Error::new(Kind::AmbiguousProject, message));
        }
    }
    // The path itself comes first, since a missing Project has no repo to ask.
    let absolute = path::absolute(argument).ok();
    paths()
        .find(|path| absolute.as_deref() == Some(Path::new(path)))
        .or_else(|| {
            let main = main_worktree(Path::new(argument)).ok()??;
            paths().find(|path| *path == main)
        })
        .ok_or_else(|| {
            let message =
                format!("{argument} isn't a Project: run moira inside its repo once to add it");
            Error::new(Kind::NotAProject, message)
        })
}

fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = process::in_repo("git", folder)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .map_err(|error| format!("can't run `git`: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    String::from_utf8(output.stdout).map_err(|_| "the repo's path isn't UTF-8".to_owned())
}

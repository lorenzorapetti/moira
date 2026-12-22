//! `moira open`: makes or finds the Worktree of a branch.

use std::env;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::project;
use crate::state::Store;
use crate::wt::{Hooks, Switch, Switched, Wt};

pub struct Request<'a> {
    pub branch: &'a str,
    /// A name or a path. Without one, it is the Project moira runs in.
    pub project: Option<&'a str>,
    /// Where a new branch starts, if not at the default branch.
    pub base: Option<&'a str>,
    pub hooks: Hooks,
}

#[derive(Serialize)]
pub struct Opened {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
    pub path: String,
    /// The Worktree is new.
    pub created: bool,
    pub warnings: Vec<String>,
}

/// Makes or finds the Worktree of a branch.
pub fn open(config: &Config, request: &Request) -> Result<Opened, Error> {
    let branch = request.branch;
    if !project::is_branch_name(branch) {
        let message = format!("{branch} isn't a branch name");
        return Err(Error::new(Kind::Usage, message));
    }
    let (project, folder) = find_project(config, request.project)?;
    let unreadable = |reason| {
        let message = format!("can't read the branches of {project}: {reason}");
        Error::new(Kind::NotAProject, message)
    };
    // Before the switch, which would run hooks.
    if project::main_branch(&project)
        .map_err(unreadable)?
        .as_deref()
        == Some(branch)
    {
        let message = format!("{branch} is checked out in the Project's main worktree, {project}");
        return Err(Error::new(Kind::Usage, message));
    }
    let exists = project::has_branch(&project, branch).map_err(unreadable)?;
    let mut warnings = Vec::new();
    if exists && request.base.is_some() {
        warnings.push(format!(
            "{branch} already exists, so --base changes nothing"
        ));
    }

    let wt = Wt::find()?;
    let switch = Switch {
        branch,
        create: !exists,
        base: request.base.filter(|_| !exists),
        hooks: request.hooks,
    };
    let switched = wt
        .switch(&folder, &switch)
        .or_else(|error| recover(&wt, &project, &folder, &switch, error))?;
    warnings.extend(switched.failure.map(|error| error.message));
    Ok(Opened {
        project: project::name(config, &project).to_owned(),
        branch: branch.to_owned(),
        path: switched.path,
        created: switched.created,
        warnings,
        project_path: project,
    })
}

/// Looks again after `wt switch` failed without naming a worktree: there may be
/// one all the same, or hooks to approve. The exit codes and messages of `wt`
/// can't tell, since they change between versions.
fn recover(
    wt: &Wt,
    project: &str,
    folder: &Path,
    switch: &Switch,
    error: Error,
) -> Result<Switched, Error> {
    let Ok(listing) = wt.list(project) else {
        return Err(error);
    };
    let found = listing
        .worktrees
        .into_iter()
        .find(|worktree| worktree.branch == switch.branch && Path::new(&worktree.path).exists());
    if switch.hooks == Hooks::Approved {
        // Without an answer, the error from the switch still says what is wrong.
        let hooks = wt
            .unapproved_hooks(folder, found.is_none())
            .unwrap_or_default();
        if !hooks.is_empty() {
            return Err(Error::hooks_need_approval(hooks));
        }
    }
    match found {
        // Someone else made it at the same time, or a hook failed before the switch.
        Some(worktree) => Ok(Switched {
            path: worktree.path,
            created: false,
            failure: Some(error),
        }),
        None => Err(error),
    }
}

/// The path of the Project to open the Worktree in, and the folder to run `wt`
/// in: the current one if it is in that Project, so that a base such as `@`
/// means what the user sees. Registers the current Project if it is new.
fn find_project(config: &Config, argument: Option<&str>) -> Result<(String, PathBuf), Error> {
    let (state, current) = project::register_current(&Store::open()?)?;
    let path = match argument {
        Some(argument) => project::find(config, &state, argument)?.to_owned(),
        None => current.clone().ok_or_else(|| {
            Error::new(
                Kind::NotAProject,
                "this folder isn't in a Project: run moira inside a git repo, or use --project",
            )
        })?,
    };
    if !project::exists(Path::new(&path)) {
        let message = format!("the Project at {path} is missing");
        return Err(Error::new(Kind::NotAProject, message));
    }
    let folder = env::current_dir()
        .ok()
        .filter(|_| current.as_ref() == Some(&path))
        .unwrap_or_else(|| PathBuf::from(&path));
    Ok((path, folder))
}

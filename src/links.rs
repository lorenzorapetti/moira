//! `moira link` and `moira unlink`: the stored Issue Link of a Worktree.

use serde::Serialize;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::project;
use crate::state::{self, Store};

/// The Issue a Worktree is for.
pub struct Link {
    pub key: String,
    /// It only comes from the branch's name.
    pub guess: bool,
}

/// The stored Issue Link of a branch of the Project at this path, or else a guess.
pub fn of(config: &Config, path: &str, records: &state::Project, branch: &str) -> Option<Link> {
    let stored = records.worktrees.get(branch);
    if let Some(key) = stored.and_then(|records| records.issue.clone()) {
        return Some(Link { key, guess: false });
    }
    let key = config.key_format(path)?.guess(branch)?;
    Some(Link { key, guess: true })
}

/// The Worktree to link or unlink.
pub struct Target<'a> {
    /// Without one, it is the branch checked out where moira runs.
    pub branch: Option<&'a str>,
    /// A name or a path. Without one, it is the Project moira runs in.
    pub project: Option<&'a str>,
}

#[derive(Serialize)]
pub struct Linked {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
    /// The key of the Issue in the stored link, if there is one now.
    pub key: Option<String>,
}

/// Stores the Issue Link of a Worktree, instead of the one it had.
pub fn link(config: &Config, target: &Target, key: &str) -> Result<Linked, Error> {
    let store = Store::open()?;
    let (project, branch) = find(config, &store, target)?;
    let usage = |message| Err(Error::new(Kind::Usage, message));
    let Some(format) = config.key_format(&project) else {
        return usage(format!(
            "{} has no Tracker: give its [project] table in config.toml an account and a scope",
            project::name(config, &project)
        ));
    };
    let Some(key) = format.parse(key) else {
        return usage(format!(
            "{key} isn't an Issue key of this Project, such as {}",
            format.example()
        ));
    };
    project::check_not_main(&project, &branch)?;
    // Otherwise the next `moira list` would drop the link again.
    if !project::find_branch(&project, &branch)?.here {
        return usage(format!("there is no branch {branch}"));
    }
    store.update(|state| {
        let worktrees = &mut state.project_mut(&project).worktrees;
        worktrees.entry(branch.clone()).or_default().issue = Some(key.clone());
    })?;
    Ok(linked(config, project, branch, Some(key)))
}

/// Clears the stored Issue Link of a Worktree, if it has one.
pub fn unlink(config: &Config, target: &Target) -> Result<Linked, Error> {
    let store = Store::open()?;
    let (project, branch) = find(config, &store, target)?;
    store.update(|state| {
        let project = state.project_mut(&project);
        project.change_records(&branch, |records| records.issue = None);
    })?;
    Ok(linked(config, project, branch, None))
}

/// The Project's path and the branch.
fn find(config: &Config, store: &Store, target: &Target) -> Result<(String, String), Error> {
    let (_, project, is_current) = project::choose(config, store, target.project)?;
    let usage = |message| Error::new(Kind::Usage, message);
    let branch = match target.branch {
        Some(branch) => {
            project::check_branch_name(branch)?;
            branch.to_owned()
        }
        None if !is_current => {
            return Err(usage(
                "moira doesn't run in this Project, so say which --branch",
            ));
        }
        None => project::current_branch()?
            .ok_or_else(|| usage("this worktree is on no branch, so say which --branch"))?,
    };
    Ok((project, branch))
}

fn linked(config: &Config, project: String, branch: String, key: Option<String>) -> Linked {
    Linked {
        project: project::name(config, &project).to_owned(),
        project_path: project,
        branch,
        key,
    }
}

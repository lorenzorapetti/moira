//! `moira link` and `moira unlink`: the stored Issue Link of a Worktree.

use std::borrow::Cow;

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
    if let Some(key) = records.issue_key(branch) {
        let key = key.to_owned();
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
    let key = parse_key(config, &project, key)?;
    project::check_not_main(&project, &branch)?;
    // Otherwise the next `moira list` would drop the link again.
    if !project::find_branch(&project, &branch)?.here {
        return Err(Error::new(
            Kind::Usage,
            format!("there is no branch {branch}"),
        ));
    }
    store.update(|state| {
        let worktrees = &mut state.project_mut(&project).worktrees;
        worktrees.entry(branch.clone()).or_default().issue = Some(key.clone());
    })?;
    Ok(linked(config, project, branch, Some(key)))
}

/// The key an argument means in the Project at this path, in the Tracker's own
/// spelling.
pub fn parse_key(config: &Config, project: &str, key: &str) -> Result<String, Error> {
    let usage = |message| Error::new(Kind::Usage, message);
    let format = config.key_format(project).ok_or_else(|| {
        usage(format!(
            "{} has no Tracker: give its [project] table in config.toml an account and a scope",
            project::name(config, project)
        ))
    })?;
    format.parse(key).ok_or_else(|| {
        usage(format!(
            "{key} isn't an Issue key of this Project, such as {}",
            format.example()
        ))
    })
}

/// Stores that the Worktree moira just opened is for this Issue, unless its link
/// changed since moira saw it as `seen`. Returns what went wrong, which is only
/// worth a warning: the Worktree is there.
pub fn store_opened(
    store: &Store,
    project: &str,
    branch: &str,
    key: &str,
    seen: Option<&str>,
) -> Option<String> {
    if seen == Some(key) {
        return None;
    }
    let updated = store.update(|state| {
        let worktrees = &mut state.project_mut(project).worktrees;
        let issue = &mut worktrees.entry(branch.to_owned()).or_default().issue;
        if issue.is_none() || issue.as_deref() == seen {
            *issue = Some(key.to_owned());
        }
    });
    let state = match updated {
        Ok(state) => state,
        Err(error) => {
            return Some(format!(
                "the Worktree isn't linked to {key}: {}. To link it, run `moira link {} \
                 --branch {} --project {}`",
                error.message,
                quoted(key),
                quoted(branch),
                quoted(project)
            ));
        }
    };
    state.projects[project]
        .issue_key(branch)
        .filter(|stored| *stored != key)
        .map(|other| format!("{branch} was linked to {other} in the meantime, so it stays that"))
}

/// The text as one argument of a shell.
fn quoted(text: &str) -> Cow<'_, str> {
    let is_plain = |character: char| character.is_alphanumeric() || "-_./".contains(character);
    if text.chars().all(is_plain) {
        return text.into();
    }
    format!("'{}'", text.replace('\'', r"'\''")).into()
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

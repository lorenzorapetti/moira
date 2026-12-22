//! `moira link` and `moira unlink`: the stored Issue Link of a Worktree.

use std::borrow::Cow;

use serde::Serialize;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::issue_key::KeyFormat;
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
    let format = key_format(config, project)?;
    format.parse(key).ok_or_else(|| {
        let example = format.example();
        let message = format!("{key} isn't an Issue key of this Project, such as {example}");
        Error::new(Kind::Usage, message)
    })
}

/// How the keys of the Project at this path look. It fails without a Tracker.
pub fn key_format<'a>(config: &'a Config, project: &str) -> Result<KeyFormat<'a>, Error> {
    config.key_format(project).ok_or_else(|| {
        let message = format!(
            "{} has no Tracker: give its [project] table in config.toml an account and a scope",
            project::name(config, project)
        );
        Error::new(Kind::Usage, message)
    })
}

/// Stores the Issue Link of a branch, unless its link changed since moira saw it as
/// `seen`. Returns the link it has then, if that is to another Issue.
fn store_unless_changed(
    store: &Store,
    project: &str,
    branch: &str,
    key: &str,
    seen: Option<&str>,
) -> Result<Option<String>, Error> {
    let state = store.update(|state| {
        let worktrees = &mut state.project_mut(project).worktrees;
        let issue = &mut worktrees.entry(branch.to_owned()).or_default().issue;
        if issue.is_none() || issue.as_deref() == seen {
            *issue = Some(key.to_owned());
        }
    })?;
    let stored = state.projects[project].issue_key(branch);
    Ok(stored.filter(|stored| *stored != key).map(str::to_owned))
}

/// What to say when a branch got this other link while moira was busy.
fn linked_meanwhile(branch: &str, other: &str) -> String {
    format!("{branch} was linked to {other} in the meantime, so it stays that")
}

/// What to say when this error kept moira from storing a link.
pub fn not_linked(error: &Error, project: &str, branch: &str, key: &str) -> String {
    format!(
        "the Worktree isn't linked to {key}: {}. To link it, run `moira link {} --branch {} \
         --project {}`",
        error.message,
        quoted(key),
        quoted(branch),
        quoted(project)
    )
}

/// Stores a match the user confirmed for a branch that had no link. Returns why it
/// didn't, if that changed while they were deciding.
pub fn store_confirmed(project: &str, branch: &str, key: &str) -> Result<Option<String>, Error> {
    if !project::find_branch(project, branch)?.here {
        let message = format!("there is no branch {branch} any more, so it isn't linked");
        return Ok(Some(message));
    }
    let other = store_unless_changed(&Store::open()?, project, branch, key, None)?;
    Ok(other.map(|other| linked_meanwhile(branch, &other)))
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
    match store_unless_changed(store, project, branch, key, seen) {
        Ok(other) => other.map(|other| linked_meanwhile(branch, &other)),
        Err(error) => Some(not_linked(&error, project, branch, key)),
    }
}

/// The text as one argument of a shell.
pub fn quoted(text: &str) -> Cow<'_, str> {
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

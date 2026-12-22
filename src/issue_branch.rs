//! Which branch `moira open KEY` opens for an Issue.

use crate::cache::SourceFile;
use crate::clock;
use crate::config::Config;
use crate::error::{Error, Kind};
use crate::issue_key;
use crate::links;
use crate::project;
use crate::state;
use crate::tracker::{self, Issue, Tracker};
use crate::wt::{Listing, Wt};

/// What `moira open KEY` was asked for, in the Project at `project`.
pub struct Wanted<'a> {
    pub project: &'a str,
    pub records: &'a state::Project,
    pub key: &'a str,
    /// The key as the user typed it, which can be the name of a branch too.
    pub argument: &'a str,
}

/// The branch to open for an Issue.
pub struct IssueBranch {
    pub branch: String,
    pub warnings: Vec<String>,
}

/// Chooses the branch of the Worktree the Issue has, or else one for a new
/// Worktree. Only the new one needs an answer from the Tracker.
pub fn choose(config: &Config, wt: &Wt, wanted: &Wanted) -> Result<IssueBranch, Error> {
    let Wanted { project, key, .. } = *wanted;
    let listing = wt.list(project)?;
    let existing = find_existing(config, wanted, &listing)?;
    let read = read(config, project, key);
    let mut warnings = Vec::new();
    match &read {
        Ok((_, issue)) if config.is_done_or_cancelled(project, issue) => {
            warnings.push(format!("{key} is already {}", issue.state));
        }
        Err(error) if existing.is_some() => {
            let message = &error.message;
            warnings.push(format!("can't tell whether {key} is done: {message}"));
        }
        _ => {}
    }
    let branch = match existing {
        Some(branch) => branch,
        None => {
            let (tracker, issue) = read?;
            name_new(wanted, tracker.as_ref(), &issue)?
        }
    };
    Ok(IssueBranch { branch, warnings })
}

/// The branch of the Worktree with a stored link to the Issue, or else of the
/// one whose name says so.
fn find_existing(
    config: &Config,
    wanted: &Wanted,
    listing: &Listing,
) -> Result<Option<String>, Error> {
    let Wanted {
        project,
        records,
        key,
        argument,
    } = *wanted;
    for guess in [false, true] {
        let is_for_issue = |branch: &&str| {
            let link = links::of(config, project, records, branch);
            link.is_some_and(|link| link.key == key && link.guess == guess)
        };
        let found: Vec<&str> = listing.branches().filter(is_for_issue).collect();
        match found[..] {
            [] => {}
            [branch] => return Ok(Some(branch.to_owned())),
            // Its name is a key, so there is no other way to open it.
            _ if found.contains(&argument) => return Ok(Some(argument.to_owned())),
            _ => {
                let message = format!(
                    "several Worktrees are for {key}, open one by its branch: {}",
                    found.join(", ")
                );
                return Err(Error::new(Kind::AmbiguousWorktree, message));
            }
        }
    }
    Ok(None)
}

/// Names the branch of a new Worktree. It can exist already, but not for
/// another Issue.
fn name_new(wanted: &Wanted, tracker: &dyn Tracker, issue: &Issue) -> Result<String, Error> {
    let key = wanted.key;
    let branch = tracker
        .suggested_branch(key)?
        .unwrap_or_else(|| issue_key::branch_name(key, &issue.title));
    let other = wanted.records.issue(&branch).filter(|other| *other != key);
    if let Some(other) = other
        // The link of a branch that is gone means nothing.
        && project::find_branch(wanted.project, &branch)?.here
    {
        let message = format!(
            "{branch}, the branch for {key}, is linked to {other}: open it by its name, or link \
             it to {key} first"
        );
        return Err(Error::new(Kind::Usage, message));
    }
    Ok(branch)
}

/// Reads the Issue from its Tracker, and caches it.
fn read(config: &Config, project: &str, key: &str) -> Result<(Box<dyn Tracker>, Issue), Error> {
    let source = config.tracker(project).expect("a key is of a Tracker");
    let file = SourceFile::of(&source);
    let tracker = tracker::connect(source.account, file.load().facts)?;
    let began = clock::now();
    let issue = tracker.get(key);
    file.save_issue(key, began, issue.clone(), tracker.facts());
    Ok((tracker, issue?))
}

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
pub struct Asked<'a> {
    pub project: &'a str,
    pub records: &'a state::Project,
    pub key: &'a str,
    /// The branch that has exactly the name the user typed, if there is one.
    pub named: Option<&'a str>,
}

/// The branch to open for an Issue.
pub struct IssueBranch {
    pub branch: String,
    pub warnings: Vec<String>,
}

/// Chooses the branch the user named, or else that of the Worktree the Issue
/// has, or else one for a new Worktree. Only the last needs an answer from the
/// Tracker.
pub fn choose(config: &Config, wt: &Wt, asked: &Asked) -> Result<IssueBranch, Error> {
    let Asked { project, key, .. } = *asked;
    let existing = match asked.named {
        Some(branch) => Some(branch.to_owned()),
        None => find_existing(config, asked, &wt.list(project)?)?,
    };
    let fetched = fetch(config, project, key);
    let mut warnings = Vec::new();
    match &fetched {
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
            let (tracker, issue) = fetched?;
            name_new(asked, tracker.as_ref(), &issue)?
        }
    };
    Ok(IssueBranch { branch, warnings })
}

/// The branch of the Worktree with a stored link to the Issue, or else of the
/// one whose name says so.
fn find_existing(
    config: &Config,
    asked: &Asked,
    listing: &Listing,
) -> Result<Option<String>, Error> {
    let Asked {
        project,
        records,
        key,
        ..
    } = *asked;
    for guess in [false, true] {
        let is_for_issue = |branch: &&str| {
            let link = links::of(config, project, records, branch);
            link.is_some_and(|link| link.key == key && link.guess == guess)
        };
        let found: Vec<&str> = listing.branches().filter(is_for_issue).collect();
        match found[..] {
            [] => {}
            [branch] => return Ok(Some(branch.to_owned())),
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
fn name_new(asked: &Asked, tracker: &dyn Tracker, issue: &Issue) -> Result<String, Error> {
    let key = asked.key;
    let branch = tracker
        .suggested_branch(key)?
        .unwrap_or_else(|| issue_key::branch_name(key, &issue.title));
    let other = asked
        .records
        .issue_key(&branch)
        .filter(|other| *other != key);
    if let Some(other) = other
        // The link of a branch that is gone means nothing.
        && project::find_branch(asked.project, &branch)?.here
    {
        let message = format!(
            "{branch}, the branch for {key}, is linked to {other}: open it by its name, or link \
             it to {key} first"
        );
        return Err(Error::new(Kind::Usage, message));
    }
    Ok(branch)
}

/// Fetches the Issue from its Tracker, and caches it.
fn fetch(config: &Config, project: &str, key: &str) -> Result<(Box<dyn Tracker>, Issue), Error> {
    let source = config.tracker(project).expect("a key is of a Tracker");
    let file = SourceFile::of(&source);
    let tracker = tracker::connect(source.account, file.load().facts)?;
    let began = clock::now();
    let issue = tracker.get(key);
    file.save_issue(key, began, issue.clone(), tracker.facts());
    Ok((tracker, issue?))
}

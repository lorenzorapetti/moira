//! Which branch `moira open KEY` opens for an Issue.

use crate::cache::TrackerFile;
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
/// has, or else one still linked to it, or else a new one. Only the last needs
/// an answer from the Tracker.
pub fn choose(config: &Config, wt: &Wt, asked: &Asked) -> Result<IssueBranch, Error> {
    let Asked { project, key, .. } = *asked;
    let existing = match asked.named {
        Some(branch) => Some(branch.to_owned()),
        None => match find_worktree(config, asked, &wt.list(project)?)? {
            Some(branch) => Some(branch),
            None => find_linked(asked)?,
        },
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
            let named = name_new(asked, tracker.as_ref(), &issue);
            if let Err(error) = &named {
                let source = config.tracker(project).expect("a key is of a Tracker");
                let file = TrackerFile::of(&source);
                file.source_file().record_rate_limit(error);
            }
            named?
        }
    };
    Ok(IssueBranch { branch, warnings })
}

/// The branch of the Worktree with a stored link to the Issue, or else of the
/// one whose name says so.
fn find_worktree(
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
        let several = format!("several Worktrees are for {key}, open one by its branch");
        if let Some(branch) = only_one(&found, &several)? {
            return Ok(Some(branch));
        }
    }
    Ok(None)
}

/// The branch with a stored link to the Issue, for when no Worktree is for it:
/// a link outlives its Worktree (ADR 0001).
fn find_linked(asked: &Asked) -> Result<Option<String>, Error> {
    let key = asked.key;
    let mut found = Vec::new();
    for (branch, records) in &asked.records.worktrees {
        // The link of a branch that is gone means nothing.
        if records.issue.as_deref() == Some(key)
            && project::find_branch(asked.project, branch)?.here
        {
            found.push(branch.as_str());
        }
    }
    let several = format!("several branches are linked to {key}, open one by its name");
    only_one(&found, &several)
}

/// The branch found, if any. Several are an error with this message.
fn only_one(found: &[&str], several: &str) -> Result<Option<String>, Error> {
    match found {
        [] => Ok(None),
        [branch] => Ok(Some((*branch).to_owned())),
        _ => {
            let message = format!("{several}: {}", found.join(", "));
            Err(Error::new(Kind::AmbiguousWorktree, message))
        }
    }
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
    let file = TrackerFile::of(&source);
    let cached = file.load();
    let service = source.account.kind().name();
    if let Some(error) = cached.standing.refusal(service, clock::now()) {
        return Err(error);
    }
    let tracker = tracker::connect(&source, cached.facts, None)?;
    let began = clock::now();
    let issue = tracker.get(key);
    file.save_issue(key, began, issue.clone(), tracker.facts());
    Ok((tracker, issue?))
}

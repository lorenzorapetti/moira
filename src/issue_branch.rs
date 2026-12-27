//! Which branch `moira open KEY` opens for an Issue, and which one `moira suggest` suggests.

use std::path::Path;

use serde::Serialize;

use crate::cache::TrackerFile;
use crate::clock;
use crate::config::{Config, TrackerOf};
use crate::error::{Error, Kind};
use crate::issue_key;
use crate::links;
use crate::parallel;
use crate::project;
use crate::state::{self, State, Store};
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
            let source = config.tracker(project).expect("a key is of a Tracker");
            name_new(asked, &source, tracker.as_ref(), &issue)?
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
fn name_new(
    asked: &Asked,
    source: &TrackerOf,
    tracker: &dyn Tracker,
    issue: &Issue,
) -> Result<String, Error> {
    let key = asked.key;
    let branch = ask_for_name(source, tracker, key)?
        .unwrap_or_else(|| issue_key::branch_name(key, &issue.title));
    check_not_taken(asked, &branch)?;
    Ok(branch)
}

/// The Tracker's own name for the branch of an Issue, if it has one.
fn ask_for_name(
    source: &TrackerOf,
    tracker: &dyn Tracker,
    key: &str,
) -> Result<Option<String>, Error> {
    let suggested = tracker.suggested_branch(key);
    if let Err(error) = &suggested {
        let file = TrackerFile::of(source);
        file.source_file().record_rate_limit(error);
    }
    suggested
}

/// Fails if the branch for the Issue is linked to another one.
fn check_not_taken(asked: &Asked, branch: &str) -> Result<(), Error> {
    let key = asked.key;
    let linked = asked.records.issue_key(branch);
    if let Some(other) = linked.filter(|other| *other != key)
        // The link of a branch that is gone means nothing.
        && project::find_branch(asked.project, branch)?.here
    {
        let message = format!(
            "{branch}, the branch for {key}, is linked to {other}: open it by its name, or link \
             it to {key} first"
        );
        return Err(Error::new(Kind::Usage, message));
    }
    Ok(())
}

/// What `moira suggest` says about an Issue that Projects of one Tracker share.
#[derive(Serialize)]
pub struct Suggestion {
    pub key: String,
    /// What to call the branch of its first Worktree. None if it has one.
    pub branch: Option<String>,
    /// The Worktree it has in one of the Projects.
    pub worktree: Option<InProject>,
    pub projects: Vec<Candidate>,
    pub warnings: Vec<String>,
}

/// A branch in a Project.
#[derive(Serialize)]
pub struct InProject {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
}

/// A Project that the Issue can get a Worktree in.
#[derive(Serialize)]
pub struct Candidate {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    /// The branch still linked to the Issue there, which goes before the suggested name.
    /// None too if there are several: the user has to name one.
    pub linked: Option<String>,
}

/// Suggests a branch for an Issue that any of these Projects, given by name or path, can
/// get a Worktree for. Without one, it is the Project moira runs in.
pub fn suggest(config: &Config, projects: &[String], key: &str) -> Result<Suggestion, Error> {
    let state = project::load(config, &Store::open()?)?;
    let projects = project::find_all_for(config, &state, projects, key)?;
    let first = &projects[0];
    let key = links::parse_key(config, first, key)?;
    let candidates = projects.iter().map(|path| Candidate {
        project: project::name(config, path).to_owned(),
        project_path: path.clone(),
        linked: linked_branch(&state, path, &key),
    });
    let mut suggestion = Suggestion {
        branch: None,
        worktree: find_in_any(config, &state, &projects, &key)?,
        projects: candidates.collect(),
        warnings: Vec::new(),
        key,
    };
    if suggestion.worktree.is_some() {
        return Ok(suggestion);
    }
    let key = &suggestion.key;
    let source = config.tracker(first).expect("a key is of a Tracker");
    let cached = TrackerFile::of(&source).load();
    let title = match cached.issue(source.scope, key) {
        Some(Ok(issue)) => issue.title.clone(),
        _ => fetch(config, first, key)?.1.title,
    };
    let suggested = tracker::connect_if_allowed(&source, None)
        .and_then(|tracker| ask_for_name(&source, tracker.as_ref(), key));
    let name = suggested.unwrap_or_else(|error| {
        let warning = format!("the Tracker suggested no name: {}", error.message);
        suggestion.warnings.push(warning);
        None
    });
    suggestion.branch = Some(name.unwrap_or_else(|| issue_key::branch_name(key, &title)));
    Ok(suggestion)
}

/// A Worktree for this Issue in any of these Projects, by a stored link or a guess.
fn find_in_any(
    config: &Config,
    state: &State,
    projects: &[String],
    key: &str,
) -> Result<Option<InProject>, Error> {
    let wt = Wt::find()?;
    let found = parallel::map(projects, |path| {
        let is_there = project::exists(Path::new(path));
        let Some(records) = state.projects.get(path).filter(|_| is_there) else {
            return Ok(None);
        };
        let listing = wt.list(path)?;
        let is_for_issue = |branch: &&str| {
            let link = links::of(config, path, records, branch);
            link.is_some_and(|link| link.key == key)
        };
        let branch = listing.branches().find(is_for_issue);
        Ok(branch.map(|branch| InProject {
            project: project::name(config, path).to_owned(),
            project_path: path.clone(),
            branch: branch.to_owned(),
        }))
    });
    let found: Vec<_> = found.into_iter().collect::<Result<_, Error>>()?;
    Ok(found.into_iter().flatten().next())
}

fn linked_branch(state: &State, project: &str, key: &str) -> Option<String> {
    let asked = Asked {
        project,
        records: state.projects.get(project)?,
        key,
        named: None,
    };
    find_linked(&asked).ok()?
}

/// Fails if this branch can't get the first Worktree of the Issue.
pub fn check_new(config: &Config, wt: &Wt, asked: &Asked, branch: &str) -> Result<(), Error> {
    let key = asked.key;
    check_not_taken(asked, branch)?;
    let listing = wt.list(asked.project)?;
    if let Some(existing) = find_worktree(config, asked, &listing)? {
        let message = format!("{key} already has a Worktree: {existing}");
        return Err(Error::new(Kind::Usage, message));
    }
    // A Start needs a new one.
    if listing.has_worktree(branch) {
        let message = format!(
            "{branch} already has a Worktree: choose another name, or link it to {key} with \
             `moira link` first"
        );
        return Err(Error::new(Kind::Usage, message));
    }
    Ok(())
}

/// Fetches the Issue from its Tracker, and caches it.
fn fetch(config: &Config, project: &str, key: &str) -> Result<(Box<dyn Tracker>, Issue), Error> {
    let source = config.tracker(project).expect("a key is of a Tracker");
    let tracker = tracker::connect_if_allowed(&source, None)?;
    let began = clock::now();
    let issue = tracker.get(key);
    TrackerFile::of(&source).save_issue(key, began, issue.clone(), tracker.facts());
    Ok((tracker, issue?))
}

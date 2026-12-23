//! A row of the dashboard: a Worktree, or an Issue with its Worktrees.

use std::slice;

use crate::dashboard::search::Matches;
use crate::list::{Details, ListedIssue, PrLookup, Row, Worktree};

/// A Worktree or an Issue that the search found.
pub struct Shown<'a> {
    pub project: &'a Row,
    pub item: Item<'a>,
    /// In the Project's name, the branch, the Issue's key and its title.
    pub matches: Matches<4>,
}

pub enum Item<'a> {
    Worktree(&'a Worktree),
    Issue {
        issue: &'a ListedIssue,
        /// Its Worktrees in this Project, in the order of `worktrees_of`.
        worktrees: Vec<&'a Worktree>,
    },
}

impl<'a> Item<'a> {
    /// The key of its Issue, stored or guessed.
    pub fn key(&self) -> Option<&'a str> {
        match self {
            Self::Issue { issue, .. } => Some(&issue.key),
            Self::Worktree(worktree) => Some(&worktree.issue.as_ref()?.key),
        }
    }

    /// What is known about its Issue.
    pub fn details(&self) -> Option<&'a Details> {
        match self {
            Self::Issue { issue, .. } => Some(&issue.details),
            Self::Worktree(worktree) => worktree.issue.as_ref()?.details.as_ref(),
        }
    }

    pub fn worktrees(&self) -> &[&'a Worktree] {
        match self {
            Self::Issue { worktrees, .. } => worktrees,
            Self::Worktree(worktree) => slice::from_ref(worktree),
        }
    }
}

impl<'a> Shown<'a> {
    /// The Worktree the row is about. An Issue can be without one, and of several it is
    /// the first.
    pub fn worktree(&self) -> Option<&'a Worktree> {
        self.item.worktrees().first().copied()
    }

    pub fn id(&self) -> RowId {
        let id = match &self.item {
            Item::Worktree(worktree) => &worktree.path,
            Item::Issue { issue, .. } => &issue.key,
        };
        RowId {
            project: self.project.path.clone(),
            id: id.clone(),
        }
    }

    /// The URL of its PR, or else what to tell the user.
    pub fn pr_url(&self) -> Result<String, String> {
        let worktree = self
            .worktree()
            .ok_or("This Issue has no Worktree, so it has no PR")?;
        let pr = worktree.pr.as_ref();
        pr.map(|pr| pr.url.clone())
            .ok_or_else(|| why_no_pr(self.project, worktree))
    }

    /// The URL of its Issue, or else what to tell the user.
    pub fn issue_url(&self) -> Result<String, String> {
        let worktree = match &self.item {
            Item::Issue { issue, .. } => return Ok(issue.details.url.clone()),
            Item::Worktree(worktree) => worktree,
        };
        let issue = worktree.issue.as_ref();
        let issue = issue.ok_or("This Worktree has no Issue")?;
        let details = issue.details.as_ref();
        details
            .map(|details| details.url.clone())
            .ok_or_else(|| match &issue.error {
                Some(error) => error.message.clone(),
                None => format!("{} isn't fetched yet", issue.key),
            })
    }
}

/// Why nothing is known about a PR of this Worktree. A lookup that failed must not look
/// like a branch without a PR.
pub fn why_no_pr(project: &Row, worktree: &Worktree) -> String {
    let last = project.forge.as_ref();
    let error = match &worktree.pr_lookup {
        PrLookup::Done => return "No PR for this branch".to_owned(),
        PrLookup::NoForge => {
            return "No PR for this branch: moira knows no Forge for its Project".to_owned();
        }
        PrLookup::Failed { error } => Some(error),
        PrLookup::Never => last.and_then(|last| last.error.as_ref()),
    };
    match error {
        Some(error) => format!("The Forge couldn't be read: {}", error.message),
        None => "The PR of this branch isn't fetched yet".to_owned(),
    }
}

/// What tells a row apart from all others of its view.
#[derive(PartialEq, Eq)]
pub struct RowId {
    /// The path of the Project.
    project: String,
    /// The path of the Worktree, or the key of the Issue.
    id: String,
}

/// The Worktrees of a Project for this Issue. Those with a stored link come first, and among
/// them those with a PR, and then those that could have one.
pub fn worktrees_of<'a>(project: &'a Row, key: &str) -> Vec<&'a Worktree> {
    let worktrees = project.worktrees.iter();
    let mut found: Vec<(_, &Worktree)> = worktrees
        .filter_map(|worktree| {
            let issue = worktree.issue.as_ref().filter(|issue| issue.key == key)?;
            let place = match (&worktree.pr, &worktree.pr_lookup) {
                (Some(_), _) => 0,
                (None, PrLookup::Never | PrLookup::Failed { .. }) => 1,
                (None, PrLookup::Done | PrLookup::NoForge) => 2,
            };
            Some(((issue.guess, place), worktree))
        })
        .collect();
    found.sort_by_key(|(place, _)| *place);
    found.into_iter().map(|(_, worktree)| worktree).collect()
}

//! A row of the dashboard: a Worktree, or an Issue with its Worktrees.

use crate::cache::LastRefresh;
use crate::clock::Time;
use crate::dashboard::search::Matches;
use crate::list::{Details, Issue, Row, Worktree};
use crate::mismatch::KnownPr;

/// A Worktree or an Issue that the search found.
pub struct Shown<'a> {
    /// Never empty. Only an Issue without a Worktree can be in several, which share the
    /// scope of a Tracker: nobody knows yet which of them it is for.
    pub projects: Vec<&'a Row>,
    pub item: Item<'a>,
    /// In the names of its Projects, the branch, the Issue's key and its title.
    pub matches: Matches<4>,
}

pub enum Item<'a> {
    Worktree(&'a Worktree),
    Issue {
        key: &'a str,
        /// As the Project of the row has it, which can have its own State categories.
        details: &'a Details,
        /// When those were fetched.
        fetched: Option<Time>,
        /// Its Worktrees in all Projects, in the order of `worktrees_of`.
        worktrees: Vec<(&'a Row, &'a Worktree)>,
    },
}

impl<'a> Item<'a> {
    /// The key of its Issue, stored or guessed.
    pub fn key(&self) -> Option<&'a str> {
        match self {
            Self::Issue { key, .. } => Some(key),
            Self::Worktree(worktree) => Some(&worktree.issue.as_ref()?.key),
        }
    }

    /// What is known about its Issue.
    pub fn details(&self) -> Option<&'a Details> {
        match self {
            Self::Issue { details, .. } => Some(details),
            Self::Worktree(worktree) => worktree.issue.as_ref()?.details.as_ref(),
        }
    }

    /// The Worktree the row is about. An Issue can be without one, and of several it is
    /// the first.
    pub fn worktree(&self) -> Option<&'a Worktree> {
        match self {
            Self::Issue { worktrees, .. } => worktrees.first().map(|(_, worktree)| *worktree),
            Self::Worktree(worktree) => Some(worktree),
        }
    }

    /// The other Worktrees of an Issue, with their Projects.
    pub fn more_worktrees(&self) -> &[(&'a Row, &'a Worktree)] {
        match self {
            Self::Issue { worktrees, .. } => worktrees.get(1..).unwrap_or_default(),
            Self::Worktree(_) => &[],
        }
    }
}

impl<'a> Shown<'a> {
    /// The Project of its Worktree, or else the first it is in.
    pub fn project(&self) -> &'a Row {
        self.projects[0]
    }

    pub fn worktree(&self) -> Option<&'a Worktree> {
        self.item.worktree()
    }

    pub fn id(&self) -> RowId {
        RowId(match &self.item {
            Item::Worktree(worktree) => worktree.path.clone(),
            Item::Issue { details, .. } => details.url.clone(),
        })
    }

    /// What to call another Worktree of its Issue. In two Projects they can have the same
    /// branch.
    pub fn name_of(&self, project: &Row, worktree: &Worktree) -> String {
        if project.path == self.project().path {
            worktree.branch.clone()
        } else {
            format!("{} in {}", worktree.branch, project.name)
        }
    }

    /// How the last refresh went that the row's Issue comes from. None without a Tracker.
    pub fn issue_refresh(&self) -> Option<&'a LastRefresh> {
        let project = self.project();
        match &self.item {
            // The usual refresh fetches mine and those with a Worktree.
            Item::Issue { key, worktrees, .. }
                if worktrees.is_empty() && !project.issues.iter().any(|mine| mine.key == *key) =>
            {
                project.every_issue_refresh.as_ref()
            }
            _ => project.tracker.as_ref(),
        }
    }

    /// The URL of its PR, or else what to tell the user.
    pub fn pr_url(&self) -> Result<String, String> {
        let worktree = self
            .worktree()
            .ok_or("This Issue has no Worktree, so it has no PR")?;
        let pr = worktree.pr.as_ref();
        pr.map(|pr| pr.url.clone())
            .ok_or_else(|| self.project().why_no_pr(worktree))
    }

    /// The URL of its Issue, or else what to tell the user.
    pub fn issue_url(&self) -> Result<String, String> {
        let worktree = match &self.item {
            Item::Issue { details, .. } => return Ok(details.url.clone()),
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

/// What tells a row apart from all others of its view: the path of the Worktree, or the URL
/// of the Issue, whose key can be another one's in another Tracker.
#[derive(PartialEq, Eq)]
pub struct RowId(String);

/// The names of these Projects in one text.
pub fn names(projects: &[&Row]) -> String {
    let names: Vec<&str> = projects.iter().map(|project| &*project.name).collect();
    names.join(", ")
}

/// The Worktrees of these Projects for an Issue. Those with a stored link come first, and
/// among them those with a PR, and then those that could have one.
pub fn worktrees_of<'a>(
    projects: impl IntoIterator<Item = &'a Row>,
    is_wanted: impl Fn(&Row, &Issue) -> bool,
) -> Vec<(&'a Row, &'a Worktree)> {
    let projects = projects.into_iter();
    let worktrees = projects.flat_map(|project| {
        project
            .worktrees
            .iter()
            .map(move |worktree| (project, worktree))
    });
    let mut found: Vec<(_, (&Row, &Worktree))> = worktrees
        .filter_map(|(project, worktree)| {
            let issue = worktree.issue.as_ref();
            let issue = issue.filter(|issue| is_wanted(project, issue))?;
            let place = match worktree.known_pr() {
                KnownPr::Is(_) => 0,
                KnownPr::Unknown => 1,
                KnownPr::Missing => 2,
            };
            Some(((issue.guess, place), (project, worktree)))
        })
        .collect();
    found.sort_by_key(|(place, _)| *place);
    found.into_iter().map(|(_, found)| found).collect()
}

//! `moira list`: every Project with its Worktrees and my Issues.

use std::collections::{BTreeMap, HashMap};
use std::thread;

use serde::Serialize;

use crate::cache::forge::{FetchedPrs, ForgeFile, ForgeSource};
use crate::cache::{SourceKind, TrackerFile, TrackerSource};
use crate::clock::{self, Time};
use crate::config::{Config, StateKind, Text, TrackerOf};
use crate::error::Error;
use crate::forge::{self, ForgeKind, ForgeOf, PullRequest};
use crate::links::{self, Link};
use crate::project;
use crate::reconcile::{self, Stale};
use crate::state::{self, Store};
use crate::tracker;
use crate::worktrees::{self, Worktrees};
use crate::wt::{self, Unmanaged, Wt};

#[derive(Serialize)]
pub struct Listed {
    pub projects: Vec<Row>,
    /// The network sources of these Projects.
    pub sources: Vec<SourceRow>,
}

/// What the cache has of a network source.
#[derive(Serialize)]
pub struct SourceRow {
    /// The name of the account, or the host of the Forge.
    pub name: String,
    #[serde(flatten)]
    pub kind: SourceKind,
    /// Seconds since it was fetched for the Project where that is the longest
    /// ago. None if it never was for any of them.
    pub age: Option<u64>,
    /// The names of the Projects it was never fetched for.
    pub never_fetched: Vec<String>,
    /// What failed in the last refresh, for any of them.
    pub error: Option<Error>,
}

#[derive(Serialize)]
pub struct Worktree {
    #[serde(flatten)]
    pub worktree: wt::Worktree,
    /// From the stored Issue Link, or else guessed.
    pub issue: Option<Issue>,
    /// The PR of its branch, as last fetched. Only `pr_lookup` tells whether
    /// None means that there is no PR.
    pub pr: Option<PullRequest>,
    pub pr_lookup: PrLookup,
}

/// What came of looking for the PR of a Worktree.
#[derive(Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PrLookup {
    /// The Project has no Forge moira knows.
    NoForge,
    /// No refresh asked for it yet.
    Never,
    /// The last refresh knows whether there is a PR.
    Done,
    /// The last refresh couldn't tell, so a PR is from an earlier one.
    Failed { error: Error },
}

#[derive(Serialize)]
pub struct Issue {
    pub key: String,
    /// It only comes from the branch's name.
    pub guess: bool,
    /// Another Worktree of the Project has the same Issue.
    pub shared: bool,
    /// Missing until a refresh found it.
    #[serde(flatten)]
    pub details: Option<Details>,
    /// Why the last refresh didn't find it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
}

#[derive(Serialize)]
pub struct MyIssue {
    pub key: String,
    #[serde(flatten)]
    pub details: Details,
}

/// What the Tracker says about an Issue, with its place among the State categories.
#[derive(Serialize)]
pub struct Details {
    pub title: String,
    pub url: String,
    /// The Tracker's own name of its state.
    pub state: String,
    pub category: String,
    pub kind: StateKind,
}

impl Details {
    fn of(config: &Config, path: &str, issue: &tracker::Issue) -> Self {
        let category = config.state_category(path, &issue.state, issue.native_kind);
        Self {
            title: issue.title.clone(),
            url: issue.url.clone(),
            state: issue.state.clone(),
            category: category.name.as_str().to_owned(),
            kind: category.kind,
        }
    }
}

#[derive(Serialize)]
pub struct Row {
    pub name: String,
    pub path: String,
    /// Its path is gone.
    pub missing: bool,
    /// The listing is from the cache, because `wt` failed.
    pub old: bool,
    /// Why `wt` failed.
    pub error: Option<Error>,
    /// The Project's session as recorded. It can be gone by now.
    pub session_id: Option<String>,
    /// The branch of the main worktree.
    pub branch: Option<String>,
    pub worktrees: Vec<Worktree>,
    pub unmanaged: Vec<Unmanaged>,
    /// My Issues that aren't done or cancelled, with a Worktree or not.
    pub issues: Vec<MyIssue>,
}

/// The Trackers' part of the cache, by the name of the account.
type TrackerSources<'a> = BTreeMap<&'a Text, TrackerSource>;

/// The Projects' Forges, with their part of the cache by host.
struct Forges<'a> {
    projects: Vec<(&'a str, ForgeOf<'a>)>,
    sources: BTreeMap<&'a str, ForgeSource>,
}

impl<'a> Forges<'a> {
    fn load(config: &'a Config, paths: &[&'a str]) -> Self {
        let projects = forge::of_projects(config, paths);
        let mut sources = BTreeMap::new();
        for (_, forge) in &projects {
            let load = || ForgeFile::of(forge).load();
            sources.entry(forge.host).or_insert_with(load);
        }
        Self { projects, sources }
    }

    /// What was fetched for the Project at this path. The outer None is for one
    /// without a Forge.
    fn fetched(&self, path: &str) -> Option<Option<&FetchedPrs>> {
        let mut projects = self.projects.iter();
        let (_, forge) = projects.find(|(project, _)| *project == path)?;
        Some(self.sources[forge.host].project(path, forge))
    }
}

/// The PR of a branch, from what was fetched for its Project.
fn look_up(fetched: Option<Option<&FetchedPrs>>, branch: &str) -> (Option<PullRequest>, PrLookup) {
    let Some(fetched) = fetched else {
        return (None, PrLookup::NoForge);
    };
    let Some(lookup) = fetched.and_then(|fetched| fetched.lookup(branch)) else {
        return (None, PrLookup::Never);
    };
    let outcome = match &lookup.error {
        Some(error) => PrLookup::Failed {
            error: error.clone(),
        },
        None => PrLookup::Done,
    };
    (lookup.pr.clone(), outcome)
}

/// Registers the Project moira runs in, if it is new. Then lists the Project
/// asked for, by name or path, or all of them, and forgets their stale records.
pub fn list(config: &Config, project: Option<&str>) -> Result<Listed, Error> {
    let store = Store::open()?;
    let (state, _) = project::register_current(&store)?;
    let paths = project::select(config, &state, project)?;
    let trackers = tracker::of_projects(config, &paths);
    let mut sources = TrackerSources::new();
    for (_, tracker) in &trackers {
        let load = || TrackerFile::of(tracker).load();
        sources.entry(tracker.name).or_insert_with(load);
    }
    let forges = Forges::load(config, &paths);
    // A broken wt is each Project's error, so that the cache still helps.
    let wt = Wt::find();
    let (mut rows, stale): (Vec<Row>, Vec<Vec<Stale>>) = thread::scope(|scope| {
        let threads: Vec<_> = paths
            .iter()
            .map(|path| {
                let records = &state.projects[*path];
                scope.spawn(|| row(config, &wt, &sources, &forges, path, records))
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("listing a Project doesn't panic"))
            .collect()
    });
    let stale: Vec<Stale> = stale.into_iter().flatten().collect();
    if let Err(error) = reconcile::forget(&store, &stale) {
        eprintln!("warning: can't drop old records: {}", error.message);
    }
    rows.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    Ok(Listed {
        projects: rows,
        sources: tracker_rows(config, &trackers, &sources)
            .chain(forge_rows(config, &forges))
            .collect(),
    })
}

fn tracker_rows<'a>(
    config: &'a Config,
    trackers: &'a [(&str, TrackerOf)],
    sources: &'a TrackerSources,
) -> impl Iterator<Item = SourceRow> + 'a {
    sources.iter().map(|(name, source)| {
        let trackers = trackers.iter().filter(|(_, tracker)| tracker.name == *name);
        let fetched = trackers.map(|(path, tracker)| {
            let fetched = source.project(path, tracker.scope);
            let fetched = fetched.map(|fetched| (fetched.at, fetched.error.as_ref()));
            (*path, fetched.unwrap_or_default())
        });
        let kind = config.accounts[*name].kind;
        source_row(config, name.as_str(), SourceKind::Tracker(kind), fetched)
    })
}

fn forge_rows<'a>(config: &'a Config, forges: &'a Forges) -> impl Iterator<Item = SourceRow> + 'a {
    forges.sources.iter().map(|(host, source)| {
        let projects = forges.projects.iter();
        let projects = projects.filter(|(_, forge)| forge.host == *host);
        let fetched = projects.map(|(path, forge)| {
            let fetched = source.project(path, forge);
            let fetched = fetched.map(|fetched| (fetched.at, fetched.error.as_ref()));
            (*path, fetched.unwrap_or_default())
        });
        source_row(config, host, SourceKind::Forge(ForgeKind::Github), fetched)
    })
}

/// Sums up a source from when it was fetched for each of its Projects, and what
/// failed.
fn source_row<'a>(
    config: &Config,
    name: &str,
    kind: SourceKind,
    fetched: impl Iterator<Item = (&'a str, (Option<Time>, Option<&'a Error>))>,
) -> SourceRow {
    let now = clock::now();
    let mut oldest: Option<Time> = None;
    let mut never_fetched = Vec::new();
    let mut errors = Vec::new();
    for (path, (at, error)) in fetched {
        match at {
            Some(at) => oldest = Some(oldest.map_or(at, |oldest| oldest.min(at))),
            None => never_fetched.push(project::name(config, path).to_owned()),
        }
        errors.extend(error.cloned());
    }
    SourceRow {
        name: name.to_owned(),
        kind,
        age: oldest.map(|at| now.saturating_sub(at) / 1000),
        never_fetched,
        error: Error::join(errors),
    }
}

fn row(
    config: &Config,
    wt: &Result<Wt, Error>,
    sources: &TrackerSources,
    forges: &Forges,
    path: &str,
    records: &state::Project,
) -> (Row, Vec<Stale>) {
    let Worktrees {
        listing,
        missing,
        old,
        failure,
    } = worktrees::read(wt, path);
    let stale = match wt {
        Ok(wt) if !missing && failure.is_none() => {
            reconcile::find_stale(wt, path, records, &listing)
        }
        _ => Vec::new(),
    };
    let tracker = config.tracker(path);
    let source = tracker.and_then(|tracker| sources.get(tracker.name));
    let fetched = tracker.and_then(|tracker| source?.project(path, tracker.scope));
    // Without it, the source has other Projects' Issues only.
    let source = source.filter(|_| fetched.is_some());
    let scope = tracker.map_or(&[][..], |tracker| tracker.scope);
    let mine = fetched.map_or(&[][..], |fetched| &fetched.mine);
    let issues = mine
        .iter()
        .filter_map(|key| source?.issue(scope, key)?.as_ref().ok())
        .filter(|issue| !config.is_done_or_cancelled(path, issue))
        .map(|issue| MyIssue {
            key: issue.key.clone(),
            details: Details::of(config, path, issue),
        })
        .collect();
    let prs = forges.fetched(path);
    let row = Row {
        name: project::name(config, path).to_owned(),
        path: path.to_owned(),
        missing,
        old,
        error: failure,
        session_id: records.session_id.clone(),
        branch: listing.branch,
        worktrees: with_details(config, source, scope, prs, path, records, listing.worktrees),
        unmanaged: listing.unmanaged,
        issues,
    };
    (row, stale)
}

/// Adds the Issue and the PR of each Worktree of the Project at this path.
fn with_details(
    config: &Config,
    source: Option<&TrackerSource>,
    scope: &[Text],
    prs: Option<Option<&FetchedPrs>>,
    path: &str,
    records: &state::Project,
    worktrees: Vec<wt::Worktree>,
) -> Vec<Worktree> {
    let mut worktrees: Vec<Worktree> = worktrees
        .into_iter()
        .map(|worktree| {
            let link = links::of(config, path, records, &worktree.branch);
            let issue = link.map(|Link { key, guess }| {
                let found = source.and_then(|source| source.issue(scope, &key));
                let issue = found.and_then(|found| found.as_ref().ok());
                Issue {
                    guess,
                    shared: false,
                    details: issue.map(|issue| Details::of(config, path, issue)),
                    error: found.and_then(|found| found.as_ref().err().cloned()),
                    key,
                }
            });
            let (pr, pr_lookup) = look_up(prs, &worktree.branch);
            Worktree {
                worktree,
                issue,
                pr,
                pr_lookup,
            }
        })
        .collect();
    let mut uses: HashMap<String, u32> = HashMap::new();
    for issue in worktrees.iter().filter_map(|row| row.issue.as_ref()) {
        *uses.entry(issue.key.clone()).or_default() += 1;
    }
    for issue in worktrees.iter_mut().filter_map(|row| row.issue.as_mut()) {
        issue.shared = uses[&issue.key] > 1;
    }
    worktrees
}

//! `moira list`: every Project with its Worktrees and my Issues.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::thread;

use serde::Serialize;

use crate::cache::{self, Source, SourceFile};
use crate::clock;
use crate::config::{Config, StateKind, Text, TrackerKind, TrackerOf};
use crate::error::Error;
use crate::links::{self, Link};
use crate::project;
use crate::reconcile::{self, Stale};
use crate::state::{self, Store};
use crate::tracker;
use crate::wt::{self, Listing, Unmanaged, Wt};

#[derive(Serialize)]
pub struct Listed {
    pub projects: Vec<Row>,
    /// The network sources of these Projects.
    pub sources: Vec<SourceRow>,
}

/// What the cache has of a network source.
#[derive(Serialize)]
pub struct SourceRow {
    /// The name of the account.
    pub name: String,
    pub kind: TrackerKind,
    /// Seconds since it was fetched for the Project where that is the longest
    /// ago. None if it never was for one of them.
    pub age: Option<u64>,
    /// Why the last refresh failed, if it did.
    pub error: Option<Error>,
}

#[derive(Serialize)]
pub struct Worktree {
    #[serde(flatten)]
    pub worktree: wt::Worktree,
    /// From the stored Issue Link, or else guessed.
    pub issue: Option<Issue>,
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
type Sources<'a> = BTreeMap<&'a Text, Source>;

/// Registers the Project moira runs in, if it is new. Then lists the Project
/// asked for, by name or path, or all of them, and forgets their stale records.
pub fn list(config: &Config, project: Option<&str>) -> Result<Listed, Error> {
    let store = Store::open()?;
    let (state, _) = project::register_current(&store)?;
    let paths = project::select(config, &state, project)?;
    let trackers: Vec<(&str, TrackerOf)> = paths
        .iter()
        .filter_map(|path| Some((*path, config.tracker(path)?)))
        .filter(|(_, tracker)| tracker::is_supported(tracker.account.kind))
        .collect();
    let mut sources = Sources::new();
    for (_, tracker) in &trackers {
        let load = || SourceFile::of(tracker).load();
        sources.entry(tracker.name).or_insert_with(load);
    }
    // A broken wt is each Project's error, so that the cache still helps.
    let wt = Wt::find();
    let (mut rows, stale): (Vec<Row>, Vec<Vec<Stale>>) = thread::scope(|scope| {
        let threads: Vec<_> = paths
            .iter()
            .map(|path| {
                let records = &state.projects[*path];
                scope.spawn(|| row(config, &wt, &sources, path, records))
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
        sources: source_rows(&trackers, &sources),
    })
}

fn source_rows(trackers: &[(&str, TrackerOf)], sources: &Sources) -> Vec<SourceRow> {
    let now = clock::now();
    let row = |(name, source): (&&Text, &Source)| {
        let trackers = trackers.iter().filter(|(_, tracker)| tracker.name == *name);
        let kind = trackers.clone().next()?.1.account.kind;
        let fetched: Vec<_> = trackers
            .map(|(path, tracker)| source.project(path, tracker.scope))
            .collect();
        // None sorts first, so one Project without a time is enough.
        let oldest = fetched.iter().map(|fetched| fetched.as_ref()?.at).min();
        let mut errors = fetched
            .iter()
            .filter_map(|fetched| fetched.as_ref()?.error.clone());
        Some(SourceRow {
            name: name.as_str().to_owned(),
            kind,
            age: oldest.flatten().map(|at| now.saturating_sub(at) / 1000),
            error: errors.next(),
        })
    };
    sources.iter().filter_map(row).collect()
}

/// What `wt` or else the cache says about a Project.
#[derive(Default)]
pub struct Read {
    pub listing: Listing,
    /// It is from the cache, because `wt` failed.
    pub old: bool,
    /// Why `wt` failed.
    pub failure: Option<Error>,
}

/// Lists the Project at this path, which can be missing.
pub fn read(wt: &Result<Wt, Error>, path: &str) -> Read {
    if !project::exists(Path::new(path)) {
        return Read::default();
    }
    match wt
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|wt| wt.list(path))
    {
        Ok(listing) => {
            cache::save_listing(path, &listing);
            Read {
                listing,
                ..Read::default()
            }
        }
        Err(error) => {
            let cached = cache::load_listing(path);
            Read {
                old: cached.is_some(),
                listing: cached.unwrap_or_default(),
                failure: Some(error),
            }
        }
    }
}

fn row(
    config: &Config,
    wt: &Result<Wt, Error>,
    sources: &Sources,
    path: &str,
    records: &state::Project,
) -> (Row, Vec<Stale>) {
    let missing = !project::exists(Path::new(path));
    let Read {
        listing,
        old,
        failure,
    } = read(wt, path);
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
    let mine = fetched.map_or(&[][..], |fetched| &fetched.mine);
    let issues = mine
        .iter()
        .filter_map(|key| source?.issue(key)?.as_ref().ok())
        .filter(|issue| !config.is_done_or_cancelled(path, issue))
        .map(|issue| MyIssue {
            key: issue.key.clone(),
            details: Details::of(config, path, issue),
        })
        .collect();
    let row = Row {
        name: project::name(config, path).to_owned(),
        path: path.to_owned(),
        missing,
        old,
        error: failure,
        session_id: records.session_id.clone(),
        branch: listing.branch,
        worktrees: with_issues(config, source, path, records, listing.worktrees),
        unmanaged: listing.unmanaged,
        issues,
    };
    (row, stale)
}

/// Adds the Issue of each Worktree of the Project at this path.
fn with_issues(
    config: &Config,
    source: Option<&Source>,
    path: &str,
    records: &state::Project,
    worktrees: Vec<wt::Worktree>,
) -> Vec<Worktree> {
    let mut worktrees: Vec<Worktree> = worktrees
        .into_iter()
        .map(|worktree| {
            let link = links::of(config, path, records, &worktree.branch);
            let issue = link.map(|Link { key, guess }| {
                let found = source.and_then(|source| source.issue(&key));
                let issue = found.and_then(|found| found.as_ref().ok());
                Issue {
                    guess,
                    shared: false,
                    details: issue.map(|issue| Details::of(config, path, issue)),
                    error: found.and_then(|found| found.as_ref().err().cloned()),
                    key,
                }
            });
            Worktree { worktree, issue }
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

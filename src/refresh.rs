//! `moira refresh`: fetching from the network sources into the cache.

use std::collections::BTreeMap;
use std::thread;

use serde::Serialize;

use crate::cache::{Found, SourceFile};
use crate::clock::{self, Time};
use crate::config::{Config, Text, TrackerKind, TrackerOf};
use crate::error::Error;
use crate::links;
use crate::list;
use crate::project;
use crate::state::{self, Store};
use crate::tracker::{self, Tracker};
use crate::wt::Wt;

/// How the refresh of one source went.
#[derive(Serialize)]
pub struct Refreshed {
    /// The name of the account.
    pub name: String,
    pub kind: TrackerKind,
    /// The first failure. The Projects before and after it can be fine.
    pub error: Option<Error>,
    /// The Issues that weren't found.
    pub warnings: Vec<String>,
}

/// What to fetch for one Project.
struct Wanted<'a> {
    path: &'a str,
    tracker: TrackerOf<'a>,
    /// The Issues of its Worktrees.
    keys: Vec<String>,
}

/// Fetches from every source of the Project asked for, or of all of them,
/// however new the cache is. It never writes the state.
pub fn refresh(config: &Config, project: Option<&str>) -> Result<Vec<Refreshed>, Error> {
    // Before moira reads which Issues to fetch: another refresh can end while
    // this one waits for its turn, and then its newer result stays.
    let began = clock::now();
    let state = Store::open()?.read()?;
    let trackers: Vec<_> = project::select(config, &state, project)?
        .into_iter()
        .filter_map(|path| Some((path, config.tracker(path)?)))
        .filter(|(_, tracker)| tracker::is_supported(tracker.account.kind))
        .collect();
    if trackers.is_empty() {
        return Ok(Vec::new());
    }
    let wt = Wt::find();
    let wanted: Vec<Wanted> = thread::scope(|scope| {
        let threads: Vec<_> = trackers
            .into_iter()
            .map(|(path, tracker)| {
                let records = &state.projects[path];
                let wt = &wt;
                scope.spawn(move || Wanted {
                    path,
                    tracker,
                    keys: worktree_issues(config, wt, path, records),
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("listing a Project doesn't panic"))
            .collect()
    });
    let mut sources: BTreeMap<&Text, Vec<Wanted>> = BTreeMap::new();
    for wanted in wanted {
        sources.entry(wanted.tracker.name).or_default().push(wanted);
    }
    Ok(thread::scope(|scope| {
        let threads: Vec<_> = sources
            .values()
            .map(|wanted| scope.spawn(|| refresh_source(config, wanted, began)))
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("refreshing a source doesn't panic"))
            .collect()
    }))
}

/// The keys of the Issues of a Project's Worktrees, stored or guessed.
fn worktree_issues(
    config: &Config,
    wt: &Result<Wt, Error>,
    path: &str,
    records: &state::Project,
) -> Vec<String> {
    let read = list::read(wt, path);
    if let Some(error) = &read.failure {
        let name = project::name(config, path);
        eprintln!("warning: {name}: {}", error.message);
    }
    let format = config.key_format(path);
    let mut keys: Vec<String> = read
        .listing
        .worktrees
        .iter()
        .filter_map(|worktree| links::of(config, path, records, &worktree.branch))
        // A link can be older than the Project's Tracker.
        .filter_map(|link| format?.parse(&link.key))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Refreshes one source for these Projects, which all have it, one after the
/// other. Each is saved as it arrives.
fn refresh_source(config: &Config, projects: &[Wanted], began: Time) -> Refreshed {
    let source = projects[0].tracker;
    let file = SourceFile::of(&source);
    let _lock = file.lock_refresh();
    let mut refreshed = Refreshed {
        name: source.name.as_str().to_owned(),
        kind: source.account.kind,
        error: None,
        warnings: Vec::new(),
    };
    let mut tracker = tracker::connect(source.account, file.load().facts);
    for wanted in projects {
        let (result, facts) = match &tracker {
            Ok(tracker) => {
                let result = fetch(config, tracker.as_ref(), wanted);
                (result, Some(tracker.facts()))
            }
            Err(error) => (Err(error.clone()), None),
        };
        match &result {
            Ok(found) => {
                let missing = found.others.iter();
                let missing = missing.filter_map(|(_, issue)| issue.as_ref().err());
                refreshed
                    .warnings
                    .extend(missing.map(|error| error.message.clone()));
            }
            Err(error) => {
                refreshed.error.get_or_insert_with(|| error.clone());
                // Asking again for the next Project wouldn't help.
                if error.is_of_source() {
                    tracker = Err(error.clone());
                }
            }
        }
        file.save(wanted.path, wanted.tracker.scope, began, result, facts);
    }
    refreshed.warnings.sort_unstable();
    refreshed.warnings.dedup();
    refreshed
}

/// Fetches my Issues that aren't done or cancelled and those of the Worktrees.
fn fetch(config: &Config, tracker: &dyn Tracker, wanted: &Wanted) -> Result<Found, Error> {
    let mut mine = tracker.list_mine(wanted.tracker.scope)?;
    mine.retain(|issue| {
        wanted.keys.contains(&issue.key) || !config.is_done_or_cancelled(wanted.path, issue)
    });
    let is_mine = |key: &String| mine.iter().any(|issue| issue.key == *key);
    let mut keys = wanted.keys.clone();
    keys.retain(|key| !is_mine(key));
    let others = tracker.get_many(&keys);
    let failures = others.iter().filter_map(|(_, issue)| issue.as_ref().err());
    if let Some(failure) = failures.into_iter().find(|error| error.is_of_source()) {
        return Err(failure.clone());
    }
    Ok(Found { mine, others })
}

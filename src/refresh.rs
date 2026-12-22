//! `moira refresh`: fetching from the network sources into the cache.

use std::collections::BTreeMap;
use std::thread;

use serde::Serialize;

use crate::cache::{Found, Refresh, SourceFile};
use crate::clock;
use crate::config::{Config, Text, TrackerKind, TrackerOf};
use crate::error::{Error, Kind};
use crate::links;
use crate::project;
use crate::state::{self, Store};
use crate::tracker::{self, Tracker};
use crate::worktrees;
use crate::wt::Wt;

/// How the refresh of one source went.
#[derive(Serialize)]
pub struct Refreshed {
    /// The name of the account.
    pub name: String,
    pub kind: TrackerKind,
    /// What failed, for any of its Projects. The others can be fine.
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
    let store = Store::open()?;
    let state = store.read()?;
    let paths = project::select(config, &state, project)?;
    let mut sources: BTreeMap<&Text, Vec<(&str, TrackerOf)>> = BTreeMap::new();
    for (path, tracker) in tracker::of_projects(config, &paths) {
        sources
            .entry(tracker.name)
            .or_default()
            .push((path, tracker));
    }
    if sources.is_empty() {
        return Ok(Vec::new());
    }
    let wt = Wt::find();
    thread::scope(|scope| {
        let threads: Vec<_> = sources
            .values()
            .map(|projects| scope.spawn(|| refresh_source(config, &store, &wt, projects)))
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("refreshing a source doesn't panic"))
            .collect()
    })
}

/// Reads which Issues the Worktrees of these Projects are for.
fn read_wanted<'a>(
    config: &Config,
    store: &Store,
    wt: &Result<Wt, Error>,
    projects: &[(&'a str, TrackerOf<'a>)],
) -> Result<Vec<Wanted<'a>>, Error> {
    let state = store.read()?;
    Ok(thread::scope(|scope| {
        let threads: Vec<_> = projects
            .iter()
            .filter_map(|(path, tracker)| Some((*path, *tracker, state.projects.get(*path)?)))
            .map(|(path, tracker, records)| {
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
    }))
}

/// The keys of the Issues of a Project's Worktrees, stored or guessed.
fn worktree_issues(
    config: &Config,
    wt: &Result<Wt, Error>,
    path: &str,
    records: &state::Project,
) -> Vec<String> {
    let read = worktrees::read(wt, path);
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
fn refresh_source(
    config: &Config,
    store: &Store,
    wt: &Result<Wt, Error>,
    projects: &[(&str, TrackerOf)],
) -> Result<Refreshed, Error> {
    let source = projects[0].1;
    let file = SourceFile::of(&source);
    let _lock = file.lock_refresh();
    // Only now, so that a refresh that waited for another one knows and fetches
    // nothing older than that one did.
    let wanted = read_wanted(config, store, wt, projects)?;
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    // Why there is no use in asking for the next Project.
    let mut down: Option<Error> = None;
    for wanted in &wanted {
        let began = clock::now();
        let connect = || tracker::connect(&wanted.tracker, file.load().facts, None);
        let tracker = down.clone().map_or_else(connect, Err);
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
                let missing = missing.filter(|error| error.kind == Kind::NotFound);
                warnings.extend(missing.map(|error| error.message.clone()));
                errors.extend(found.failure());
            }
            Err(error) => {
                errors.push(error.clone());
                if error.is_of_source() {
                    down = Some(error.clone());
                }
            }
        }
        let refresh = Refresh {
            project: wanted.path,
            scope: wanted.tracker.scope,
            began,
            result,
        };
        file.save(refresh, facts);
    }
    warnings.sort_unstable();
    warnings.dedup();
    Ok(Refreshed {
        name: source.name.as_str().to_owned(),
        kind: source.account.kind,
        error: Error::join(errors),
        warnings,
    })
}

/// Fetches my Issues that aren't done or cancelled and those of the Worktrees.
/// It fails only without mine.
fn fetch(config: &Config, tracker: &dyn Tracker, wanted: &Wanted) -> Result<Found, Error> {
    let mut mine = tracker.list_mine()?;
    mine.retain(|issue| {
        wanted.keys.contains(&issue.key) || !config.is_done_or_cancelled(wanted.path, issue)
    });
    let is_mine = |key: &String| mine.iter().any(|issue| issue.key == *key);
    let mut keys = wanted.keys.clone();
    keys.retain(|key| !is_mine(key));
    let others = tracker.get_many(&keys);
    Ok(Found { mine, others })
}

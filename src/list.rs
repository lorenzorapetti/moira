//! `moira list`: every Project with its Worktrees.

use std::collections::HashMap;
use std::path::Path;
use std::thread;

use serde::Serialize;

use crate::cache;
use crate::config::Config;
use crate::error::Error;
use crate::project;
use crate::reconcile::{self, Stale};
use crate::state::{self, Store};
use crate::wt::{self, Listing, Unmanaged, Wt};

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
}

/// Registers the Project moira runs in, if it is new. Then lists the Project
/// asked for, by name or path, or all of them, and forgets their stale records.
pub fn list(config: &Config, project: Option<&str>) -> Result<Vec<Row>, Error> {
    let store = Store::open()?;
    let (state, _) = project::register_current(&store)?;
    let paths = match project {
        Some(argument) => vec![project::find(config, &state, argument)?],
        None => state.projects.keys().map(String::as_str).collect(),
    };
    // A broken wt is each Project's error, so that the cache still helps.
    let wt = Wt::find();
    let (mut rows, stale): (Vec<Row>, Vec<Vec<Stale>>) = thread::scope(|scope| {
        let threads: Vec<_> = paths
            .iter()
            .map(|path| {
                let records = &state.projects[*path];
                scope.spawn(|| row(config, &wt, path, records))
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
    Ok(rows)
}

fn row(
    config: &Config,
    wt: &Result<Wt, Error>,
    path: &str,
    records: &state::Project,
) -> (Row, Vec<Stale>) {
    let mut stale = Vec::new();
    let missing = !project::exists(Path::new(path));
    let mut old = false;
    let mut failure = None;
    let mut listing = Listing::default();
    if !missing {
        let live = wt
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|wt| Ok((wt, wt.list(path)?)));
        match live {
            Ok((wt, live)) => {
                stale = reconcile::find_stale(wt, path, records, &live);
                cache::save_listing(path, &live);
                listing = live;
            }
            Err(error) => {
                failure = Some(error);
                if let Some(cached) = cache::load_listing(path) {
                    old = true;
                    listing = cached;
                }
            }
        }
    }
    let row = Row {
        name: project::name(config, path).to_owned(),
        path: path.to_owned(),
        missing,
        old,
        error: failure,
        session_id: records.session_id.clone(),
        branch: listing.branch,
        worktrees: with_issues(config, path, records, listing.worktrees),
        unmanaged: listing.unmanaged,
    };
    (row, stale)
}

/// Adds the Issue of each Worktree of the Project at this path.
fn with_issues(
    config: &Config,
    path: &str,
    records: &state::Project,
    worktrees: Vec<wt::Worktree>,
) -> Vec<Worktree> {
    let format = config.key_format(path);
    let stored = |branch: &str| records.worktrees.get(branch)?.issue.clone();
    let mut worktrees: Vec<Worktree> = worktrees
        .into_iter()
        .map(|worktree| {
            let stored = stored(&worktree.branch);
            let guess = stored.is_none();
            let key = stored.or_else(|| format?.guess(&worktree.branch));
            let issue = key.map(|key| Issue {
                key,
                guess,
                shared: false,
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

//! `moira list`: every Project with its Worktrees.

use std::env;
use std::path::Path;
use std::thread;

use serde::Serialize;

use crate::cache;
use crate::config::Config;
use crate::error::Error;
use crate::project;
use crate::state::{State, Store};
use crate::wt::{Listing, Wt};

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
    #[serde(flatten)]
    pub listing: Listing,
}

/// Registers the Project moira runs in, if it is new. Then lists the Project
/// asked for, by name or path, or all of them.
pub fn list(config: &Config, project: Option<&str>) -> Result<Vec<Row>, Error> {
    let state = register_current(&Store::open()?)?;
    let paths = match project {
        Some(argument) => vec![project::find(config, &state, argument)?],
        None => state.projects.keys().map(String::as_str).collect(),
    };
    // A broken wt is each Project's error, so that the cache still helps.
    let wt = Wt::find();
    let mut rows: Vec<Row> = thread::scope(|scope| {
        let threads: Vec<_> = paths
            .iter()
            .map(|path| scope.spawn(|| row(config, &wt, path)))
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("listing a Project doesn't panic"))
            .collect()
    });
    rows.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    Ok(rows)
}

fn register_current(store: &Store) -> Result<State, Error> {
    let state = store.read()?;
    let current = env::current_dir()
        .map_err(|error| error.to_string())
        .and_then(|folder| project::main_worktree(&folder));
    match current {
        Ok(Some(path)) if !state.projects.contains_key(&path) => store.update(|state| {
            state.projects.entry(path).or_default();
        }),
        Ok(_) => Ok(state),
        Err(message) => {
            eprintln!("warning: can't tell which Project this folder is in: {message}");
            Ok(state)
        }
    }
}

fn row(config: &Config, wt: &Result<Wt, Error>, path: &str) -> Row {
    let mut row = Row {
        name: project::name(config, path).to_owned(),
        path: path.to_owned(),
        missing: !project::exists(Path::new(path)),
        old: false,
        error: None,
        listing: Listing::default(),
    };
    if !row.missing {
        match wt
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|wt| wt.list(path))
        {
            Ok(listing) => {
                cache::save_listing(path, &listing);
                row.listing = listing;
            }
            Err(error) => {
                row.error = Some(error);
                if let Some(listing) = cache::load_listing(path) {
                    row.old = true;
                    row.listing = listing;
                }
            }
        }
    }
    row
}

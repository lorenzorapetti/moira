//! What the threads of the dashboard work with: they read what it shows, refresh the
//! cache and ask Rex.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::clock::{self, Time};
use crate::config::Config;
use crate::dashboard::app::{OpenTabs, Snapshot};
use crate::dashboard::schedule::{Reading, Refresh};
use crate::error::{Error, Kind};
use crate::list::{self, Due, Known, Listings, Row};
use crate::project;
use crate::reconcile;
use crate::refresh::{self, Job, Progress, Sources, Trigger};
use crate::rex;
use crate::state::{State, Store};
use crate::wt::Wt;

pub struct Desk {
    /// Read only once, and so are its tokens.
    config: Config,
    store: Store,
    /// The last good one, for when it can't be read any more.
    state: Mutex<State>,
    /// When the dashboard started, or since when the clock is right if it was ahead
    /// then.
    started: AtomicU64,
    /// None until `wt` works.
    wt: Mutex<Option<Wt>>,
    /// How the last listing of each Project went, by its path.
    listings: Mutex<BTreeMap<String, Listing>>,
}

struct Listing {
    /// It came from the cache.
    is_old: bool,
    /// Why `wt` failed.
    error: Option<Error>,
}

impl Desk {
    /// Registers the Projects of the config and the one moira runs in.
    pub fn new(config: Config) -> Result<Self, Error> {
        let store = Store::open()?;
        let (state, _) = project::register(&config, &store)?;
        Ok(Self {
            config,
            store,
            state: Mutex::new(state),
            started: AtomicU64::new(clock::now()),
            wt: Mutex::default(),
            listings: Mutex::default(),
        })
    }

    /// The state, or the last good one and why there is no newer one.
    fn read_state(&self) -> (State, Option<Error>) {
        let mut last = lock(&self.state);
        match project::load_quietly(&self.config, &self.store) {
            Ok(state) => {
                last.clone_from(&state);
                (state, None)
            }
            Err(error) => (last.clone(), Some(error)),
        }
    }

    /// Before that, a rejected token gets one more try.
    fn started(&self) -> Time {
        let now = clock::now();
        self.started.fetch_min(now, Ordering::Relaxed).min(now)
    }

    /// Reads what to show. Only what is at least `max_age` old is due for a refresh.
    pub fn read(&self, reading: Reading, max_age: Option<Time>) -> Snapshot {
        let (state, failure) = self.read_state();
        let has_state = failure.is_none();
        let mut problems: Vec<String> = failure.iter().map(describe_state_failure).collect();
        let paths: Vec<&str> = state.projects.keys().map(String::as_str).collect();
        let due = Due {
            max_age,
            started: Some(self.started()),
        };
        let mut known_wt = lock(&self.wt);
        let known = match reading {
            Reading::Cached => {
                let mut known = list::read(&self.config, &state, &paths, Listings::Cached, due);
                self.mark_failures(&mut known);
                known
            }
            Reading::Live => {
                let wt = known_wt.take().map_or_else(Wt::find, Ok);
                let live = Listings::Live(&wt);
                let known = list::read(&self.config, &state, &paths, live, due);
                *known_wt = wt.ok();
                self.note_failures(&known);
                known
            }
        };
        problems.extend(known_wt.as_ref().and_then(Wt::warning));
        let Known {
            projects,
            sources,
            stale,
        } = known;
        // The next read tries again if another process has the state.
        if has_state
            && let Err(error) = reconcile::forget(&self.store, &stale)
            && error.kind != Kind::StateBusy
        {
            problems.push(format!("can't drop old records: {}", error.message));
        }
        Snapshot {
            projects,
            sources,
            problems,
        }
    }

    fn note_failures(&self, known: &Known) {
        let projects = known.projects.iter();
        let listing = |row: &Row| Listing {
            is_old: row.old,
            error: row.error.clone(),
        };
        *lock(&self.listings) = projects
            .map(|row| (row.path.clone(), listing(row)))
            .collect();
    }

    /// The cache doesn't say that `wt` fails.
    fn mark_failures(&self, known: &mut Known) {
        let listings = lock(&self.listings);
        for row in &mut known.projects {
            if let Some(listing) = listings.get(&row.path) {
                row.old = listing.is_old;
                row.error.clone_from(&listing.error);
            }
        }
    }

    /// Refreshes the cache, and returns what to tell the user if that failed. Most
    /// failures are in the cache too.
    pub fn refresh(
        &self,
        refresh: &Refresh,
        on_progress: &(dyn Fn(Progress) + Sync),
    ) -> Option<String> {
        let (state, _) = self.read_state();
        let mut projects: Vec<&str> = state.projects.keys().map(String::as_str).collect();
        let mut sources = Sources::All;
        let old = |max_age| Trigger::Automatic {
            max_age,
            started: Some(self.started()),
            daemon: None,
        };
        let trigger = match refresh {
            Refresh::Typed => Trigger::Typed { at: clock::now() },
            Refresh::Old { max_age } => old(*max_age),
            Refresh::Pending {
                projects: pending,
                max_age,
            } => {
                projects.retain(|path| pending.iter().any(|pending| pending == path));
                sources = Sources::Forges;
                old(*max_age)
            }
        };
        let refreshed = refresh::run(&Job {
            config: &self.config,
            projects: &projects,
            sources,
            trigger,
            read_state: &|| Ok(self.read_state().0),
            on_progress,
        });
        let failures: Vec<String> = match refreshed {
            Err(error) => vec![error.message],
            Ok(refreshed) => refreshed
                .into_iter()
                .filter_map(|refreshed| {
                    let error = refreshed.error?;
                    Some(format!("{}: {}", refreshed.source, error.message))
                })
                .collect(),
        };
        (!failures.is_empty()).then(|| failures.join("; "))
    }
}

/// Asks Rex which of these windows are open.
pub fn find_open(windows: &[String]) -> OpenTabs {
    let ids: Vec<&str> = windows.iter().map(String::as_str).collect();
    match rex::find(&ids) {
        Err(unavailable) => OpenTabs::Unknown(unavailable.reason()),
        Ok(found) => {
            let is_open = found.iter().map(Option::is_some);
            OpenTabs::Known(windows.iter().cloned().zip(is_open).collect())
        }
    }
}

fn describe_state_failure(error: &Error) -> String {
    match error.kind {
        Kind::StateTooNew => "moira was updated, restart it".to_owned(),
        _ => error.message.clone(),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

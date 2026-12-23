//! What the threads of the dashboard work with: they read what it shows, refresh the
//! cache and ask Rex.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::clock::{self, Time};
use crate::config::Config;
use crate::daemon;
use crate::dashboard::actions::{
    self, NameQuery, NamesFound, Order, Outcome, Said, ToStart, WorktreeAt,
};
use crate::dashboard::app::{OpenTabs, Snapshot};
use crate::dashboard::schedule::{Reading, Refresh};
use crate::error::{Error, Kind};
use crate::list::{self, Known, Listings, Row};
use crate::open::ChosenSession;
use crate::project;
use crate::reconcile;
use crate::refresh::{self, Due, Job, Progress, Target, Trigger};
use crate::rex;
use crate::state::{State, Store};
use crate::wt::Wt;

/// What the dashboard shows about Rex.
pub struct RexReport {
    pub tabs: OpenTabs,
    /// Rex runs, and the daemon doesn't.
    pub lacks_daemon: bool,
}

pub struct Desk {
    /// Read only once. Its tokens are read again when the user refreshes, because one
    /// can be new since it was rejected.
    config: Mutex<Arc<Config>>,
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
            config: Mutex::new(Arc::new(config)),
            store,
            state: Mutex::new(state),
            started: AtomicU64::new(clock::now()),
            wt: Mutex::default(),
            listings: Mutex::default(),
        })
    }

    fn config(&self) -> Arc<Config> {
        Arc::clone(&lock(&self.config))
    }

    /// The state, or the last good one and why there is no newer one.
    fn read_state(&self, config: &Config) -> (State, Option<Error>) {
        let mut last = lock(&self.state);
        match project::load_quietly(config, &self.store) {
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

    fn due(&self, max_age: Time) -> Due {
        Due {
            max_age,
            started: Some(self.started()),
        }
    }

    /// Reads what to show. Only what is at least `max_age` old is due for a refresh.
    pub fn read(&self, reading: Reading, max_age: Option<Time>) -> Snapshot {
        let config = &*self.config();
        let (state, failure) = self.read_state(config);
        let has_state = failure.is_none();
        let is_outdated = failure
            .as_ref()
            .is_some_and(|error| error.kind == Kind::StateTooNew);
        // That one has a line of its own.
        let failure = failure.filter(|_| !is_outdated);
        let mut problems: Vec<String> = failure.into_iter().map(|error| error.message).collect();
        let paths: Vec<&str> = state.projects.keys().map(String::as_str).collect();
        let due = max_age.map(|max_age| self.due(max_age));
        let mut known_wt = lock(&self.wt);
        let known = match reading {
            Reading::Cached => {
                let mut known = list::read(config, &state, &paths, Listings::Cached, due);
                self.mark_failures(&mut known);
                known
            }
            Reading::Live => {
                let wt = known_wt.take().map_or_else(Wt::find, Ok);
                let live = Listings::Live(&wt);
                let known = list::read(config, &state, &paths, live, due);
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
            is_outdated,
        }
    }

    /// Opens a Worktree, and returns the Project it is new in, if it is.
    pub fn open(&self, order: Order) -> (Outcome, Option<String>) {
        let config = &*self.config();
        let state = match self.read_state(config) {
            (state, None) => state,
            (_, Some(error)) => return (Outcome::Refused(actions::describe(&error)), None),
        };
        let project = order.opening.project().to_owned();
        let (outcome, is_new) = actions::open(config, &state, order);
        (outcome, is_new.then_some(project))
    }

    /// Opens the Tab of a Worktree in the session the user chose.
    pub fn hand_off(&self, worktree: &WorktreeAt, session: &ChosenSession) -> Vec<Said> {
        match self.read_state(&self.config()) {
            (_, None) => actions::hand_off_to(worktree, session),
            (_, Some(error)) => vec![Said::problem(actions::describe(&error))],
        }
    }

    /// Starts an Issue. That never writes the state, so the last good one will do.
    pub fn start(&self, to_start: &ToStart) -> Vec<Said> {
        let config = &*self.config();
        actions::start(config, &self.read_state(config).0, to_start)
    }

    pub fn suggest(&self, query: NameQuery) -> NamesFound {
        let config = &*self.config();
        actions::suggest(config, &self.read_state(config).0, query)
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
        if matches!(refresh, Refresh::Typed { .. }) {
            let mut config = lock(&self.config);
            *config = Arc::new(config.with_unread_tokens());
        }
        let config = &*self.config();
        let (state, _) = self.read_state(config);
        let mut projects: Vec<&str> = state.projects.keys().map(String::as_str).collect();
        let old = |max_age| Trigger::Automatic {
            due: self.due(max_age),
            daemon: None,
        };
        let typed = Trigger::Typed { at: clock::now() };
        let mut only = |chosen: &[String]| {
            projects.retain(|path| chosen.iter().any(|chosen| chosen == path));
        };
        let (trigger, targets) = match refresh {
            Refresh::Typed { every_issue } => {
                let targets = if *every_issue {
                    // One after the other, because both ask the Trackers.
                    &[Target::Usual, Target::EveryIssue][..]
                } else {
                    &[Target::Usual]
                };
                (typed, targets)
            }
            Refresh::Old { max_age } => (old(*max_age), &[Target::Usual][..]),
            Refresh::Pending { projects, max_age } => {
                only(projects);
                (max_age.map_or(typed, old), &[Target::Prs][..])
            }
            Refresh::EveryIssue { projects, max_age } => {
                only(projects);
                (max_age.map_or(typed, old), &[Target::EveryIssue][..])
            }
        };
        let mut failures: Vec<String> = Vec::new();
        for target in targets {
            let refreshed = refresh::run(&Job {
                config,
                projects: &projects,
                target: *target,
                trigger,
                read_state: &|| Ok(self.read_state(config).0),
                on_progress,
            });
            let failed: Vec<String> = match refreshed {
                Err(error) => vec![error.message],
                Ok(refreshed) => refreshed
                    .into_iter()
                    .filter_map(|refreshed| {
                        let error = refreshed.error?;
                        Some(format!("{}: {}", refreshed.source, error.message))
                    })
                    .collect(),
            };
            for failure in failed {
                // What fails for my Issues mostly fails for everybody's too.
                if !failures.contains(&failure) {
                    failures.push(failure);
                }
            }
        }
        (!failures.is_empty()).then(|| failures.join("; "))
    }
}

/// Asks Rex which of these windows are open, and looks whether it runs without the
/// daemon.
pub fn check_rex_and_daemon(windows: &[String]) -> RexReport {
    // Before and after Rex is asked, because the daemon starts and ends with it.
    let was_stopped = daemon_is_stopped();
    // Without windows, only a missing daemon is a reason to ask Rex.
    let (tabs, rex_answers) = if windows.is_empty() {
        let rex_answers = was_stopped && rex::find(&[]).is_ok();
        (OpenTabs::Known(HashMap::new()), rex_answers)
    } else {
        let tabs = find_open(windows);
        let rex_answers = matches!(tabs, OpenTabs::Known(_));
        (tabs, rex_answers)
    };
    RexReport {
        tabs,
        lacks_daemon: was_stopped && rex_answers && daemon_is_stopped(),
    }
}

/// Asks Rex which of these windows are open.
fn find_open(windows: &[String]) -> OpenTabs {
    let ids: Vec<&str> = windows.iter().map(String::as_str).collect();
    match rex::find(&ids) {
        Err(unavailable) => OpenTabs::Unknown(unavailable.reason()),
        Ok(found) => {
            let is_open = found.iter().map(Option::is_some);
            OpenTabs::Known(windows.iter().cloned().zip(is_open).collect())
        }
    }
}

/// False also when nobody can tell.
fn daemon_is_stopped() -> bool {
    daemon::is_running().is_ok_and(|is_running| !is_running)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

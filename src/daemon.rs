//! The daemon: one process that follows Rex for as long as it runs, and records the
//! Tabs the user creates. Its output is its log.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, TryLockError};
use std::io;
use std::time::Duration;

use crate::error::{Error, Kind};
use crate::lock;
use crate::parallel;
use crate::project;
use crate::records::{self, NewTab};
use crate::rex::{self, Created, Events, Window};
use crate::state::{State, Store};
use crate::xdg;

/// How long to leave a locked state alone.
const RETRY: Duration = Duration::from_secs(1);
/// How often to look whether the state is from a newer moira by now.
const STATE_CHECK: Duration = Duration::from_secs(5);
/// How long to wait for the state at once. It is short, because the folders of new
/// tabs have to be read before the user goes elsewhere.
const LOCK_TIMEOUT: Duration = Duration::from_millis(100);

/// Another daemon runs, so this one has nothing to do.
pub struct AlreadyRunning;

/// Runs until Rex ends or something fails. It never waits for Rex or connects
/// again, because connecting can start Rex.
pub fn run() -> Result<AlreadyRunning, Error> {
    let Some(_lock) = lock()? else {
        return Ok(AlreadyRunning);
    };
    let store = Store::open()?.with_lock_timeout(LOCK_TIMEOUT);
    // One from a newer moira stops the daemon before it does anything.
    store.read()?;
    // First the events, so that no tab is created unseen after the check of all.
    let mut events = Events::open()?;
    let mut watch = Watch {
        store,
        sessions: HashMap::new(),
        waiting: VecDeque::new(),
        is_late: false,
    };
    watch.check(None)?;
    loop {
        watch.record()?;
        let timeout = if watch.waiting.is_empty() {
            STATE_CHECK
        } else {
            RETRY
        };
        match events.next(timeout)? {
            Some(created) => watch.check(Some(&created))?,
            None => drop(watch.store.read()?),
        }
    }
}

struct Watch {
    store: Store,
    /// The session each window was last seen in.
    sessions: HashMap<String, String>,
    /// What still has to be recorded, the oldest first.
    waiting: VecDeque<NewTab>,
    /// The log already says that they have to wait.
    is_late: bool,
}

impl Watch {
    /// Looks which of the tabs just created are in a Worktree of a known Project,
    /// or which of all tabs. If Rex can't tell, the daemon has to end: the next one
    /// checks all tabs again.
    fn check(&mut self, created: Option<&Created>) -> Result<(), Error> {
        let mut windows = rex::windows(created)?;
        // Moving a tab creates it again in the other session. Its panes can be
        // anywhere by then. Undoing a close creates it again where it was.
        windows.retain(|window| {
            let session = window.session_id.clone();
            let old = self.sessions.insert(window.id.clone(), session);
            old.is_none_or(|old| old == window.session_id)
        });
        let state = self.store.read()?;
        // A Tab stays with its Worktree, wherever its panes are now.
        windows.retain(|window| !state.has_tab(&window.id));
        let new = parallel::map(&windows, |window| new_tab(&state, window));
        self.waiting.extend(new.into_iter().flatten());
        Ok(())
    }

    /// Records what was found, as far as it can now. The rest stays for later.
    fn record(&mut self) -> Result<(), Error> {
        while let Some(tab) = self.waiting.front() {
            let state = self.store.read()?;
            // While it waited, it can have become a Tab of another Worktree.
            if !state.has_tab(&tab.window) {
                match records::add_tab(&self.store, &state, tab) {
                    // It can also have been closed again.
                    Ok(_) => {}
                    Err(error) if matches!(error.kind, Kind::StateBusy | Kind::RexUnavailable) => {
                        if !self.is_late {
                            eprintln!("warning: new Tabs are recorded later: {}", error.message);
                        }
                        self.is_late = true;
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                }
            }
            self.waiting.pop_front();
            self.is_late = false;
        }
        Ok(())
    }
}

/// The window as a Tab of the Worktree it has a pane in, if that is of a Project in the
/// state. If there are several, the first one counts.
fn new_tab(state: &State, window: &Window) -> Option<NewTab> {
    // A deleted folder is in no Worktree any more.
    let folders = window.folders.iter().filter(|folder| folder.is_dir());
    let mut worktrees = folders.filter_map(|folder| {
        project::worktree_at(folder).unwrap_or_else(|reason| {
            let folder = folder.display();
            eprintln!("warning: can't tell which Worktree {folder} is in: {reason}");
            None
        })
    });
    let (project, branch) = worktrees.find(|(project, _)| state.projects.contains_key(project))?;
    Some(NewTab {
        project,
        branch,
        window: window.id.clone(),
        // Whoever recorded it meanwhile, such as the plugin, knows better.
        can_move: false,
    })
}

/// Takes the lock that only one daemon can hold, or returns None if another one
/// has it. It ends when the returned file is dropped or the process dies.
fn lock() -> Result<Option<File>, Error> {
    let base =
        xdg::runtime_base().map_err(|error| Error::new(Kind::LockFailed, error.to_string()))?;
    let folder = base.join("moira");
    let file = folder.join("daemon.lock");
    let failed = |error: io::Error| {
        let message = format!("can't lock {}: {error}", file.display());
        Error::new(Kind::LockFailed, message)
    };
    fs::create_dir_all(&folder).map_err(failed)?;
    let lock = lock::open(&file).map_err(failed)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(failed(error)),
    }
}

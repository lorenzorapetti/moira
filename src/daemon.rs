//! The daemon: one process that follows Rex for as long as it runs, records the Tabs
//! the user creates, remembers which were used last, and refreshes what is old while
//! an app is connected. Its output is its log.

mod refresher;

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::PathBuf;
use std::process;
use std::thread;
use std::time::{Duration, Instant};

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

use crate::cache;
use crate::config::Config;
use crate::daemon::refresher::Refresher;
use crate::error::{Error, Kind};
use crate::lock;
use crate::parallel;
use crate::project;
use crate::records::{self, NewTab};
use crate::rex::{self, Client, Created, Event, Events, Window};
use crate::state::{State, Store};
use crate::xdg;

const LOCK_FILE: &str = "daemon.lock";
/// How long to leave a locked state alone.
const RETRY: Duration = Duration::from_secs(1);
/// How often to look whether the state is from a newer moira by now.
const STATE_CHECK: Duration = Duration::from_secs(5);
/// How long to wait for the state at once. It is short, because the folders of new
/// tabs have to be read before the user goes elsewhere.
const LOCK_TIMEOUT: Duration = Duration::from_millis(100);
/// How often to save at most which windows were used last.
const SAVE_INTERVAL: Duration = Duration::from_secs(1);
/// How long to wait while others look at the lock.
const LOCK_RETRY: Duration = Duration::from_millis(10);
/// How many windows to remember. Nothing tells which closed ones stay closed.
const USED_WINDOWS: usize = 500;

/// Another daemon runs, so this one has nothing to do.
pub struct AlreadyRunning;

/// Runs until Rex ends, something fails or a signal asks it to end. It never waits
/// for Rex or connects again, because connecting can start Rex.
pub fn run() -> Result<AlreadyRunning, Error> {
    let Some(_lock) = lock()? else {
        return Ok(AlreadyRunning);
    };
    let store = Store::open()?.with_lock_timeout(LOCK_TIMEOUT);
    // One from a newer moira stops the daemon before it does anything.
    store.read()?;
    // First the events, so that no tab is created unseen after the check of all.
    let mut events = Events::open(take_signals())?;
    let mut watch = Watch {
        store,
        sessions: HashMap::new(),
        waiting: VecDeque::new(),
        is_late: false,
    };
    let mut used = UsedWindows::load();
    let mut end = follow(&mut events, &mut watch, &mut used);
    for event in events.rest() {
        match event {
            Event::Activated(window) => used.add(window),
            // It can have ended a `rex` too, and that is no failure.
            Event::Signal(signal) => end = Ok(signal),
            Event::Created(_)
            | Event::AppJoined(_)
            | Event::ConnectionChanged { .. }
            | Event::ClientLeft(_) => {}
        }
    }
    used.finish();
    // This stops its `rex`.
    drop(events);
    let signal = end?;
    // Ends the way it would have without all this, so that the caller can tell.
    let _ = emulate_default_handler(signal);
    process::exit(1)
}

/// From now on Ctrl-C, SIGTERM and a terminal that closes don't end moira, but are
/// events. Those it was started to ignore, as `nohup` does, stay ignored.
fn take_signals() -> Option<Signals> {
    let ignored = ignored_signals().unwrap_or(0);
    let taken = [SIGHUP, SIGINT, SIGTERM]
        .into_iter()
        .filter(|signal| ignored & (1 << (signal - 1)) == 0);
    Signals::new(taken)
        .inspect_err(|error| eprintln!("warning: a signal ends the daemon at once: {error}"))
        .ok()
}

/// One bit for each signal that moira ignores, the lowest for signal 1. None if the
/// system can't tell.
fn ignored_signals() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let mask = status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))?;
    u64::from_str_radix(mask.trim(), 16).ok()
}

/// Handles the events until something fails, or returns the signal that asks the
/// daemon to end.
fn follow(events: &mut Events, watch: &mut Watch, used: &mut UsedWindows) -> Result<i32, Error> {
    let mut apps = Apps::find()?;
    watch.check(None)?;
    let mut checked_at = Instant::now();
    loop {
        watch.record()?;
        used.save_if_due();
        // Other events don't put it off.
        if checked_at.elapsed() >= STATE_CHECK {
            watch.store.read()?;
            checked_at = Instant::now();
        }
        let timeout = if watch.waiting.is_empty() {
            STATE_CHECK.saturating_sub(checked_at.elapsed())
        } else {
            RETRY
        };
        let timeout = used.due_in().map_or(timeout, |due| due.min(timeout));
        match events.next(timeout)? {
            Some(Event::Created(created)) => watch.check(Some(&created))?,
            Some(Event::Activated(window)) => used.add(window),
            Some(Event::AppJoined(app)) => apps.join(&app),
            Some(Event::ConnectionChanged {
                client,
                is_connected,
            }) => apps.change(&client, is_connected),
            Some(Event::ClientLeft(client)) => apps.leave(&client),
            Some(Event::Signal(signal)) => return Ok(signal),
            None => {}
        }
    }
}

/// The apps that are clients of Rex. Without one that is connected, nobody can see
/// what is refreshed.
struct Apps {
    /// Whether each has a connection now, by its ID.
    connected: HashMap<String, bool>,
    refresher: Refresher,
}

impl Apps {
    fn find() -> Result<Self, Error> {
        let mut apps = Self {
            connected: HashMap::new(),
            refresher: Refresher::start(),
        };
        for app in rex::apps()? {
            apps.join(&app);
        }
        Ok(apps)
    }

    fn join(&mut self, app: &Client) {
        self.update(|connected| {
            connected.insert(app.id.clone(), app.is_connected());
        });
    }

    /// Rex doesn't say what kind of client it is, so only known apps count.
    fn change(&mut self, client: &str, is_connected: bool) {
        self.update(|connected| {
            if let Some(known) = connected.get_mut(client) {
                *known = is_connected;
            }
        });
    }

    fn leave(&mut self, client: &str) {
        self.update(|connected| {
            connected.remove(client);
        });
    }

    /// Applies a change, and tells the refresher if it matters.
    fn update(&mut self, change: impl FnOnce(&mut HashMap<String, bool>)) {
        let count = |connected: &HashMap<String, bool>| {
            connected.values().filter(|connected| **connected).count()
        };
        let before = count(&self.connected);
        change(&mut self.connected);
        let now = count(&self.connected);
        if now != before {
            self.refresher.set_app_connected(now > 0);
        }
    }
}

/// The windows used last. They don't have to be Tabs, since one can be used before it
/// is recorded.
struct UsedWindows {
    /// The latest first.
    windows: Vec<String>,
    /// Whether the cache doesn't have them yet.
    is_unsaved: bool,
    /// When it last tried to save them.
    tried_at: Instant,
    /// The log already says that they can't be saved.
    is_failing: bool,
}

impl UsedWindows {
    fn load() -> Self {
        Self {
            windows: cache::load_used_windows(),
            is_unsaved: false,
            // The daemon before this one can have saved them just now.
            tried_at: Instant::now(),
            is_failing: false,
        }
    }

    fn add(&mut self, window: String) {
        if self.windows.first() == Some(&window) {
            return;
        }
        self.windows.retain(|other| *other != window);
        self.windows.insert(0, window);
        self.windows.truncate(USED_WINDOWS);
        self.is_unsaved = true;
    }

    /// How long until the next save, or None if there is nothing to save.
    fn due_in(&self) -> Option<Duration> {
        let left = SAVE_INTERVAL.saturating_sub(self.tried_at.elapsed());
        self.is_unsaved.then_some(left)
    }

    /// After a failure it is due again a second later.
    fn save_if_due(&mut self) {
        if self.due_in() != Some(Duration::ZERO) {
            return;
        }
        let saved = cache::save_used_windows(&self.windows);
        self.tried_at = Instant::now();
        self.is_unsaved = saved.is_err();
        if let Err(message) = &saved
            && !self.is_failing
        {
            eprintln!("warning: {message}");
        }
        self.is_failing = saved.is_err();
    }

    /// Saves what is left before the daemon ends, not sooner than it may.
    fn finish(&mut self) {
        if let Some(due) = self.due_in() {
            thread::sleep(due);
            self.save_if_due();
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
        // Read each time, because the user can change it. A broken one names no
        // Projects, and every other command says what is wrong with it.
        let config = Config::load_quietly().ok();
        let named = config.map_or_else(Vec::new, |config| project::only_in_config(&config, &state));
        let new = parallel::map(&windows, |window| new_tab(&state, &named, window));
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
/// `state` or of one `named` only in the config. If there are several, the first counts.
fn new_tab(state: &State, named: &[String], window: &Window) -> Option<NewTab> {
    // A deleted folder is in no Worktree any more.
    let folders = window.folders.iter().filter(|folder| folder.is_dir());
    let mut worktrees = folders.filter_map(|folder| {
        project::worktree_at(folder).unwrap_or_else(|reason| {
            let folder = folder.display();
            eprintln!("warning: can't tell which Worktree {folder} is in: {reason}");
            None
        })
    });
    let is_registered = |project: &String| state.projects.contains_key(project);
    let (project, branch) =
        worktrees.find(|(project, _)| is_registered(project) || named.contains(project))?;
    Some(NewTab {
        is_new_project: !is_registered(&project),
        project,
        branch,
        window: window.id.clone(),
        // Whoever recorded it meanwhile, such as the plugin, knows better.
        can_move: false,
    })
}

/// Whether a daemon runs. It has the lock to itself, so nobody can share it then.
/// `lock` knows that one who shares it only looks.
pub fn is_running() -> io::Result<bool> {
    let lock = match File::open(lock_folder()?.join(LOCK_FILE)) {
        Ok(lock) => lock,
        // No daemon ran yet.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    match lock.try_lock_shared() {
        // Not only by closing the file, because a program that another thread just
        // started can still have it open.
        Ok(()) => lock.unlock().map(|()| false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn lock_folder() -> io::Result<PathBuf> {
    Ok(xdg::runtime_base()?.join("moira"))
}

/// Takes the lock that only one daemon can hold, or returns None if another one
/// has it. It ends when the returned file is dropped or the process dies.
fn lock() -> Result<Option<File>, Error> {
    let folder = lock_folder().map_err(|error| Error::new(Kind::LockFailed, error.to_string()))?;
    let file = folder.join(LOCK_FILE);
    let failed = |error: io::Error| {
        let message = format!("can't lock {}: {error}", file.display());
        Error::new(Kind::LockFailed, message)
    };
    fs::create_dir_all(&folder).map_err(failed)?;
    let lock = lock::open(&file).map_err(failed)?;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(failed(error)),
        }
        // It can be shared unless a daemon has it. Then others only look whether one
        // runs, which is over in a moment.
        match lock.try_lock_shared() {
            Ok(()) => lock.unlock().map_err(failed)?,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(failed(error)),
        }
        thread::sleep(LOCK_RETRY);
    }
}

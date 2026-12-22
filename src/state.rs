//! The state store: the facts no other tool knows (ADR 0001).

use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Kind};
use crate::lock;
use crate::xdg;

const VERSION: u64 = 1;
/// How long a writer normally waits for the lock, and how often it tries.
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);
const LOCK_RETRY: Duration = Duration::from_millis(20);

/// What `state.json` holds. A field it doesn't know makes the file unreadable,
/// because the next write would lose it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    version: u64,
    /// By the path of the Project's main worktree.
    pub projects: BTreeMap<String, Project>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// By branch, which can outlive its Worktree.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub worktrees: BTreeMap<String, WorktreeRecords>,
}

impl State {
    /// Whether a window is recorded as a Tab of any Worktree.
    pub fn has_tab(&self, window: &str) -> bool {
        let projects = self.projects.values();
        let mut worktrees = projects.flat_map(|project| project.worktrees.values());
        worktrees.any(|records| records.tabs.iter().any(|tab| tab == window))
    }

    /// Forgets that a window is a Tab.
    pub fn drop_tab(&mut self, window: &str) {
        for project in self.projects.values_mut() {
            let branches: Vec<String> = project.worktrees.keys().cloned().collect();
            for branch in branches {
                project.change_records(&branch, |records| {
                    records.tabs.retain(|tab| tab != window);
                });
            }
        }
    }

    /// The Project at this path, added if it is new.
    pub fn project_mut(&mut self, path: &str) -> &mut Project {
        self.projects.entry(path.to_owned()).or_default()
    }
}

impl Project {
    /// The Tabs recorded for the Worktree of a branch, the oldest first.
    pub fn tabs(&self, branch: &str) -> &[String] {
        self.worktrees
            .get(branch)
            .map_or(&[], |records| &records.tabs)
    }

    /// Makes this its session if it has none, or still the one that is `gone`. Another
    /// process can have recorded one since moira looked, and the first wins.
    pub fn record_session(&mut self, session: &str, gone: Option<&str>) {
        if self.session_id.is_none() || self.session_id.as_deref() == gone {
            self.session_id = Some(session.to_owned());
        }
    }

    /// The key of the Issue in the stored Issue Link of a branch.
    pub fn issue_key(&self, branch: &str) -> Option<&str> {
        self.worktrees.get(branch)?.issue.as_deref()
    }

    /// Changes the records of a branch if it has any, and forgets the branch
    /// once nothing is left of them.
    pub fn change_records(&mut self, branch: &str, change: impl FnOnce(&mut WorktreeRecords)) {
        if let Some(records) = self.worktrees.get_mut(branch) {
            change(records);
            if *records == WorktreeRecords::default() {
                self.worktrees.remove(branch);
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRecords {
    /// The key of the Issue in the stored Issue Link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    /// The Rex window IDs of its Tabs, the oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            version: VERSION,
            projects: BTreeMap::new(),
        }
    }
}

pub struct Store {
    dir: PathBuf,
    lock_timeout: Duration,
}

impl Store {
    pub fn open() -> Result<Self, Error> {
        let dir = xdg::state_dir().ok_or_else(|| {
            Error::new(
                Kind::StateFailed,
                "can't tell where the state is: HOME isn't set",
            )
        })?;
        Ok(Self {
            dir,
            lock_timeout: LOCK_TIMEOUT,
        })
    }

    /// The same store for a writer that waits only this long for the lock.
    pub fn with_lock_timeout(self, lock_timeout: Duration) -> Self {
        Self {
            lock_timeout,
            ..self
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    /// Takes no lock: writers replace the file in one step.
    pub fn read(&self) -> Result<State, Error> {
        let file = self.file();
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(State::default()),
            Err(error) => return Err(self.failed("read", &error)),
        };
        self.parse(&bytes)
    }

    fn parse(&self, bytes: &[u8]) -> Result<State, Error> {
        let unreadable = |error| self.failed("read", &error);
        // The version comes first: a newer file can have any other shape.
        let json: Value = serde_json::from_slice(bytes).map_err(unreadable)?;
        match json.get("version").and_then(Value::as_u64) {
            Some(VERSION) => serde_json::from_value(json).map_err(unreadable),
            Some(newer) if newer > VERSION => Err(self.too_new(newer)),
            _ => Err(self.failed("read", &"it has no valid version")),
        }
    }

    /// Applies one change to the newest state and returns the result. The
    /// change must be quick, since other processes wait for the lock: no calls
    /// to `wt`, Rex or the network.
    pub fn update(&self, change: impl FnOnce(&mut State)) -> Result<State, Error> {
        let _lock = self.lock()?;
        let old = self.read()?;
        let mut new = old.clone();
        change(&mut new);
        if new != old {
            self.write(&new)
                .map_err(|error| self.failed("write", &error))?;
        }
        Ok(new)
    }

    /// Locks a file of its own, because a write replaces `state.json`. The
    /// lock ends when the returned file is dropped or the process dies.
    fn lock(&self) -> Result<File, Error> {
        fs::create_dir_all(&self.dir).map_err(|error| self.failed("write", &error))?;
        let lock = lock::open(&self.dir.join("state.lock"))
            .map_err(|error| self.failed("lock", &error))?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(TryLockError::Error(error)) => return Err(self.failed("lock", &error)),
                Err(TryLockError::WouldBlock) if start.elapsed() < self.lock_timeout => {
                    thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::WouldBlock) => return Err(self.busy()),
            }
        }
    }

    /// Needs the lock, which also makes the temporary file's name safe.
    fn write(&self, state: &State) -> io::Result<()> {
        let temporary = self.dir.join("state.json.tmp");
        let mut json = serde_json::to_vec_pretty(state)?;
        json.push(b'\n');
        let mut file = File::create(&temporary)?;
        file.write_all(&json)?;
        file.sync_all()?;
        fs::rename(temporary, self.file())
    }

    fn busy(&self) -> Error {
        Error::new(
            Kind::StateBusy,
            format!(
                "another moira kept {} locked for {} s, try again",
                self.file().display(),
                self.lock_timeout.as_secs_f32()
            ),
        )
    }

    fn too_new(&self, version: u64) -> Error {
        let file = self.file();
        let file = file.display();
        Error::new(
            Kind::StateTooNew,
            format!(
                "{file} has version {version}, from a newer moira, and this one reads version \
                 {VERSION}. Upgrade moira, or restore {file}.v{VERSION}.bak, which loses every \
                 change made since the upgrade"
            ),
        )
    }

    fn failed(&self, action: &str, reason: &dyn Display) -> Error {
        let file = self.file();
        Error::new(
            Kind::StateFailed,
            format!("can't {action} {}: {reason}", file.display()),
        )
    }
}

//! The refreshes of the daemon. They have a thread of their own, so that a slow one
//! doesn't hold up the events of Rex.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::cache::SourceId;
use crate::clock::{self, Time};
use crate::config::Config;
use crate::error::{Error, Kind};
use crate::refresh::{self, ByDaemon, Due, Trigger};

/// How often to look for old sources.
const CHECK: Duration = Duration::from_secs(10);
/// How long to leave a source alone after a refresh at least, unless an app connects.
/// Normally the cache knows longer waits, but it can be impossible to write.
const REST: Duration = Duration::from_secs(60);

/// Refreshes old sources while an app is connected, until it is dropped.
pub struct Refresher(Sender<bool>);

impl Refresher {
    pub fn start() -> Self {
        let (sender, is_app_connected) = mpsc::channel();
        let memory = Memory {
            started: clock::now(),
            rests: Vec::new(),
            logged: BTreeMap::new(),
            missing_files: Vec::new(),
        };
        thread::spawn(move || run(&is_app_connected, memory));
        Self(sender)
    }

    /// If one is connected, old sources are refreshed at once.
    pub fn set_app_connected(&self, is_connected: bool) {
        // It listens for as long as this exists.
        let _ = self.0.send(is_connected);
    }
}

fn run(is_app_connected: &Receiver<bool>, mut memory: Memory) {
    let mut is_connected = false;
    loop {
        let change = if is_connected {
            is_app_connected.recv_timeout(CHECK)
        } else {
            let change = is_app_connected.recv();
            change.map_err(|_| RecvTimeoutError::Disconnected)
        };
        match change {
            Ok(change) => {
                // There can be more after a slow refresh, and only the last one counts.
                is_connected = is_app_connected.try_iter().last().unwrap_or(change);
                // A token can be there by now.
                memory.rests.clear();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if is_connected {
            memory.refresh_old();
        }
    }
}

/// What the daemon remembers of its refreshes.
struct Memory {
    /// When it started, or since when the clock is right if it was ahead then.
    started: Time,
    rests: Vec<Rest>,
    /// The last failure in the log by source, or by None for one of them all.
    logged: BTreeMap<Option<SourceId>, String>,
    /// The missing files of the config that are in the log.
    missing_files: Vec<String>,
}

/// A source to leave alone for a while.
struct Rest {
    source: SourceId,
    until: Instant,
}

impl Memory {
    fn refresh_old(&mut self) {
        let failure = self.try_refresh_old().err();
        // That one ends the daemon, which then says so itself.
        let failure = failure.filter(|error| error.kind != Kind::StateTooNew);
        self.log(None, failure.map(|error| error.message));
    }

    fn try_refresh_old(&mut self) -> Result<(), Error> {
        // Read each time, because the user can change it. The tokens can change too.
        let config = Config::load_quietly()?;
        for missing in &config.missing_files {
            if !self.missing_files.contains(missing) {
                eprintln!("warning: {missing}");
            }
        }
        self.missing_files.clone_from(&config.missing_files);
        let Some(max_age) = config.refresh.max_age_unseen() else {
            return Ok(());
        };
        // Else every token rejected from now on would look like one from before.
        self.started = self.started.min(clock::now());
        self.rests.retain(|rest| Instant::now() < rest.until);
        let resting: Vec<_> = self.rests.iter().map(|rest| rest.source.clone()).collect();
        let trigger = Trigger::Automatic {
            due: Due {
                max_age,
                started: Some(self.started),
            },
            daemon: Some(ByDaemon { resting: &resting }),
        };
        for refreshed in refresh::refresh(&config, None, trigger)? {
            let source = refreshed.source;
            let failure = refreshed.error;
            let failure = failure.map(|error| format!("{source}: {}", error.message));
            self.log(Some(source.clone()), failure);
            // The cache doesn't say that there is no token.
            let rest = if refreshed.lacks_token {
                Duration::from_millis(max_age)
            } else {
                REST
            };
            self.rests.extend(
                Instant::now()
                    .checked_add(rest)
                    .map(|until| Rest { source, until }),
            );
        }
        Ok(())
    }

    /// Logs what failed, unless that is what it logged last about this source.
    fn log(&mut self, source: Option<SourceId>, failure: Option<String>) {
        let Some(failure) = failure else {
            self.logged.remove(&source);
            return;
        };
        if self.logged.get(&source) != Some(&failure) {
            eprintln!("warning: {failure}");
            self.logged.insert(source, failure);
        }
    }
}

//! The refreshes of the daemon. They have a thread of their own, so that a slow one
//! doesn't hold up the events of Rex.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::cache::SourceKind;
use crate::clock::{self, Time};
use crate::config::Config;
use crate::error::{Error, Kind};
use crate::refresh::{self, Refreshed, Trigger};

/// How often to look for old sources.
const CHECK: Duration = Duration::from_secs(10);
/// How long to leave a source alone after a refresh at least. Normally the cache knows
/// longer waits, but it can be impossible to write.
const REST: Duration = Duration::from_secs(60);

/// Refreshes old sources while an app is connected, until it is dropped.
pub struct Refresher(Sender<bool>);

impl Refresher {
    pub fn start() -> Self {
        let (sender, is_app_connected) = mpsc::channel();
        let sources = Sources {
            started: clock::now(),
            rests: Vec::new(),
            logged: BTreeMap::new(),
        };
        thread::spawn(move || run(&is_app_connected, sources));
        Self(sender)
    }

    /// If one is connected, old sources are refreshed at once.
    pub fn set_app_connected(&self, is_connected: bool) {
        // It listens for as long as this exists.
        let _ = self.0.send(is_connected);
    }
}

fn run(is_app_connected: &Receiver<bool>, mut sources: Sources) {
    let mut is_connected = false;
    loop {
        let change = if is_connected {
            is_app_connected.recv_timeout(CHECK)
        } else {
            let change = is_app_connected.recv();
            change.map_err(|_| RecvTimeoutError::Disconnected)
        };
        match change {
            // There can be more after a slow refresh, and only the last one counts.
            Ok(change) => is_connected = is_app_connected.try_iter().last().unwrap_or(change),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if is_connected {
            sources.refresh_old();
        }
    }
}

/// What the daemon remembers of its refreshes.
struct Sources {
    started: Time,
    rests: Vec<Rest>,
    /// The last failure in the log by source, or by nothing for one of them all.
    logged: BTreeMap<String, String>,
}

/// A source to leave alone for a while.
struct Rest {
    source: (String, SourceKind),
    until: Instant,
}

impl Sources {
    fn refresh_old(&mut self) {
        let failure = self.try_refresh_old().err();
        // That one ends the daemon, which then says so itself.
        let failure = failure.filter(|error| error.kind != Kind::StateTooNew);
        self.log(String::new(), failure.map(|error| error.message));
    }

    fn try_refresh_old(&mut self) -> Result<(), Error> {
        // Read each time, because the user can change it. The tokens can change too.
        let config = Config::load_quietly()?;
        let Some(max_age) = config.refresh.max_age_unseen() else {
            return Ok(());
        };
        self.rests.retain(|rest| Instant::now() < rest.until);
        let resting: Vec<_> = self.rests.iter().map(|rest| rest.source.clone()).collect();
        let trigger = Trigger::Daemon {
            max_age,
            started: self.started,
            resting: &resting,
        };
        for source in refresh::refresh(&config, None, trigger)? {
            let Refreshed {
                name,
                kind,
                error,
                lacks_token,
                ..
            } = source;
            let label = kind.describe(&name);
            let failure = error.map(|error| format!("{label}: {}", error.message));
            self.log(label, failure);
            // The cache doesn't say that there is no token.
            let rest = if lacks_token {
                Duration::from_millis(max_age)
            } else {
                REST
            };
            self.rests
                .extend(Instant::now().checked_add(rest).map(|until| Rest {
                    source: (name, kind),
                    until,
                }));
        }
        Ok(())
    }

    /// Logs what failed, unless that is what it logged last about this source.
    fn log(&mut self, source: String, failure: Option<String>) {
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

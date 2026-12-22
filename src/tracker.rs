//! What moira asks of any Tracker. Each kind of Tracker has an adapter.

mod linear;
mod orbit;

use std::thread;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{Account, Config, StateKind, Text, TrackerKind, TrackerOf};
use crate::error::{Error, Kind};
use crate::start::{Rules, Started};

/// How many Issues are read one by one at the same time.
const AT_ONCE: usize = 8;

/// An Issue as its Tracker has it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Issue {
    pub key: String,
    pub title: String,
    pub url: String,
    /// The Tracker's own name of its state.
    pub state: String,
    /// The kind the Tracker itself gives that state.
    pub native_kind: StateKind,
}

impl Issue {
    pub fn set_state(&mut self, state: State) {
        self.state = state.name;
        self.native_kind = state.kind;
    }
}

/// A state Issues can be in, as the Tracker has it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct State {
    pub id: String,
    pub name: String,
    /// The kind the Tracker itself gives it.
    pub kind: StateKind,
    /// Its place in the Tracker's own order.
    pub position: i64,
}

/// The intents of moira. Errors have one of the kinds `auth`, `not_found`,
/// `conflict`, `rate_limited` and `unavailable`.
pub trait Tracker: Send + Sync {
    fn get(&self, key: &str) -> Result<Issue, Error>;

    /// Reads several Issues. Once the Tracker itself fails, it doesn't ask for
    /// the rest, which then have the same error.
    fn get_many(&self, keys: &[String]) -> Vec<(String, Result<Issue, Error>)> {
        let mut found = Vec::new();
        let mut down: Option<Error> = None;
        for keys in keys.chunks(AT_ONCE) {
            if let Some(error) = &down {
                found.extend(keys.iter().map(|key| (key.clone(), Err(error.clone()))));
                continue;
            }
            let issues: Vec<_> = thread::scope(|scope| {
                let threads: Vec<_> = keys
                    .iter()
                    .map(|key| (key, scope.spawn(|| self.get(key))))
                    .collect();
                threads
                    .into_iter()
                    .map(|(key, thread)| {
                        let issue = thread.join().expect("reading an Issue doesn't panic");
                        (key.clone(), issue)
                    })
                    .collect()
            });
            down = failure_of_tracker(&issues).cloned();
            found.extend(issues);
        }
        found
    }

    /// The Issues assigned to me in this scope, done and cancelled ones included.
    fn list_mine(&self, scope: &[Text]) -> Result<Vec<Issue>, Error>;

    /// Every Issue in this scope.
    #[expect(dead_code, reason = "for the dashboard's toggle")]
    fn list_all(&self, scope: &[Text]) -> Result<Vec<Issue>, Error>;

    /// The Issue the Tracker itself ties to a branch, if it knows about branches.
    #[expect(dead_code, reason = "guesses come from the branch's name alone")]
    fn find_by_branch(&self, _branch: &str) -> Result<Option<Issue>, Error> {
        Ok(None)
    }

    /// The branch name the Tracker suggests for an Issue, if it does that.
    fn suggested_branch(&self, _key: &str) -> Result<Option<String>, Error> {
        Ok(None)
    }

    /// Moves an Issue forward and assigns it to me, as far as the rules say. An
    /// error means neither part could be tried.
    fn start(&self, key: &str, rules: &Rules) -> Result<Started, Error>;

    /// What the adapter wants to remember for the next run, such as my user ID.
    fn facts(&self) -> Value;
}

/// Why the Tracker failed, and not just some of these Issues.
fn failure_of_tracker(issues: &[(String, Result<Issue, Error>)]) -> Option<&Error> {
    let mut errors = issues.iter().filter_map(|(_, issue)| issue.as_ref().err());
    if let Some(error) = errors.clone().find(|error| error.is_of_account()) {
        return Some(error);
    }
    // One Issue can be what the Tracker fails on, but hardly all of them.
    let all_failed = errors.clone().filter(|error| error.is_of_source()).count() == issues.len();
    errors.next().filter(|_| all_failed)
}

fn not_found(service: &str, what: &str) -> Error {
    let message = format!("{service} has no {what}, or the token has no access to it");
    Error::new(Kind::NotFound, message)
}

/// The Projects at these paths that have a Tracker moira can read.
pub fn of_projects<'a>(config: &'a Config, paths: &[&'a str]) -> Vec<(&'a str, TrackerOf<'a>)> {
    paths
        .iter()
        .filter_map(|path| Some((*path, config.tracker(path)?)))
        .filter(|(_, tracker)| is_supported(tracker.account.kind))
        .collect()
}

/// Whether `connect` has an adapter for this kind of Tracker.
fn is_supported(kind: TrackerKind) -> bool {
    match kind {
        TrackerKind::Orbit | TrackerKind::Linear => true,
        TrackerKind::Github => false,
    }
}

/// The adapter for an account, with the facts of the run before. All it asks
/// for has to be over by `until`.
pub fn connect(
    account: &Account,
    facts: Option<Value>,
    until: Option<Instant>,
) -> Result<Box<dyn Tracker>, Error> {
    let token = account
        .token()
        .map_err(|reason| Error::new(Kind::Auth, reason))?;
    match account.kind {
        TrackerKind::Orbit => Ok(Box::new(orbit::Orbit::new(account, token, facts, until))),
        TrackerKind::Linear => Ok(Box::new(linear::Linear::new(account, token, until))),
        TrackerKind::Github => Err(Error::new(
            Kind::Unavailable,
            format!("moira can't read {} yet", account.kind.name()),
        )),
    }
}

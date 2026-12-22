//! What moira asks of any Tracker. Each kind of Tracker has an adapter.

mod orbit;

use std::thread;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{Account, StateKind, Text, TrackerKind};
use crate::error::{Error, Kind};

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

/// The intents of moira. Errors have one of the kinds `auth`, `not_found`,
/// `conflict`, `rate_limited` and `unavailable`.
pub trait Tracker: Send + Sync {
    fn get(&self, key: &str) -> Result<Issue, Error>;

    /// Reads several Issues. It stops early, without the rest, once the
    /// Tracker itself fails.
    fn get_many(&self, keys: &[String]) -> Vec<(String, Result<Issue, Error>)> {
        let mut found = Vec::new();
        for keys in keys.chunks(AT_ONCE) {
            thread::scope(|scope| {
                let threads: Vec<_> = keys
                    .iter()
                    .map(|key| (key, scope.spawn(|| self.get(key))))
                    .collect();
                found.extend(threads.into_iter().map(|(key, thread)| {
                    let issue = thread.join().expect("reading an Issue doesn't panic");
                    (key.clone(), issue)
                }));
            });
            if found.iter().any(|(_, issue)| failed(issue)) {
                break;
            }
        }
        found
    }

    /// The Issues assigned to me in this scope, done and cancelled ones included.
    fn list_mine(&self, scope: &[Text]) -> Result<Vec<Issue>, Error>;

    /// Every Issue in this scope.
    #[expect(dead_code, reason = "for the dashboard's toggle")]
    fn list_all(&self, scope: &[Text]) -> Result<Vec<Issue>, Error>;

    /// The Issue the Tracker itself ties to a branch, if it knows about branches.
    #[expect(dead_code, reason = "only Linear has it")]
    fn find_by_branch(&self, _branch: &str) -> Result<Option<Issue>, Error> {
        Ok(None)
    }

    /// The branch name the Tracker suggests for an Issue, if it does that.
    #[expect(dead_code, reason = "for opening an Issue")]
    fn suggested_branch(&self, _key: &str) -> Result<Option<String>, Error> {
        Ok(None)
    }

    /// What the adapter wants to remember for the next run, such as my user ID.
    fn facts(&self) -> Value;
}

/// Whether the Tracker failed, and not just this Issue.
fn failed(issue: &Result<Issue, Error>) -> bool {
    issue.as_ref().is_err_and(Error::is_of_source)
}

/// Whether moira has an adapter for this kind of Tracker.
pub fn is_supported(kind: TrackerKind) -> bool {
    kind == TrackerKind::Orbit
}

/// The adapter for an account, with the facts of the run before.
pub fn connect(account: &Account, facts: Option<Value>) -> Result<Box<dyn Tracker>, Error> {
    let token = account
        .token()
        .map_err(|reason| Error::new(Kind::Auth, reason))?;
    match account.kind {
        TrackerKind::Orbit => Ok(Box::new(orbit::Orbit::new(account, token, facts))),
        TrackerKind::Linear | TrackerKind::Github => Err(Error::new(
            Kind::Unavailable,
            format!("moira can't read {} yet", account.kind.name()),
        )),
    }
}

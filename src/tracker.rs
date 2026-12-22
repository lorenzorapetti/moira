//! What moira asks of any Tracker. Each kind of Tracker has an adapter.

mod facts;
mod github;
mod linear;
mod orbit;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::TrackerFile;
use crate::clock;
use crate::config::{Config, StateKind, TrackerKind, TrackerOf};
use crate::error::{Error, Kind};
use crate::http::{Budget, Limit};
use crate::parallel;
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

/// The intents of moira, for the Tracker of one Project. Errors have one of the
/// kinds `auth`, `not_found`, `conflict`, `rate_limited` and `unavailable`.
pub trait Tracker: Send + Sync {
    fn get(&self, key: &str) -> Result<Issue, Error>;

    /// Reads several Issues. Once the Tracker itself fails, it doesn't ask for
    /// the rest, which then have the same error.
    fn get_many(&self, keys: &[String]) -> Vec<(String, Result<Issue, Error>)> {
        ask_each(keys, |key| self.get(key))
    }

    /// The Issues assigned to me in its scope, done and cancelled ones included.
    fn list_mine(&self) -> Result<Vec<Issue>, Error>;

    /// Every Issue in its scope.
    #[expect(dead_code, reason = "for the dashboard's toggle")]
    fn list_all(&self) -> Result<Vec<Issue>, Error>;

    /// The Issue the Tracker itself ties to a branch, if it knows about branches.
    fn find_by_branch(&self, _branch: &str) -> Result<Option<Issue>, Error> {
        Ok(None)
    }

    /// The same for several branches. Once the Tracker itself fails, it doesn't ask
    /// for the rest, which then have the same error.
    fn find_by_branches(&self, branches: &[String]) -> Vec<(String, Result<Option<Issue>, Error>)> {
        ask_each(branches, |branch| self.find_by_branch(branch))
    }

    /// The branch name the Tracker suggests for an Issue, if it does that.
    fn suggested_branch(&self, _key: &str) -> Result<Option<String>, Error> {
        Ok(None)
    }

    /// Moves an Issue forward and assigns it to me, as far as the rules say. An
    /// error means neither part could be tried.
    fn start(&self, key: &str, rules: &Rules) -> Result<Started, Error>;

    /// What the Tracker last said is left of its budgets for requests, if it did.
    fn budget(&self) -> Option<Budget>;

    /// What the adapter wants to remember for the next run, such as my user ID.
    fn facts(&self) -> Value;
}

/// Asks about each of these, some at the same time, until the Tracker itself fails.
fn ask_each<T: Send>(
    asked: &[String],
    ask: impl Fn(&str) -> Result<T, Error> + Sync,
) -> Vec<(String, Result<T, Error>)> {
    let mut answers = Vec::new();
    let mut down: Option<Error> = None;
    for asked in asked.chunks(AT_ONCE) {
        if let Some(error) = &down {
            answers.extend(asked.iter().map(|one| (one.clone(), Err(error.clone()))));
            continue;
        }
        let some = parallel::map(asked, |one| (one.clone(), ask(one)));
        down = failure_of_tracker(&some).cloned();
        answers.extend(some);
    }
    answers
}

/// Why the Tracker failed, and not just some of these questions.
pub fn failure_of_tracker<T>(answers: &[(String, Result<T, Error>)]) -> Option<&Error> {
    let mut errors = answers
        .iter()
        .filter_map(|(_, answer)| answer.as_ref().err());
    if let Some(error) = errors.clone().find(|error| error.is_of_account()) {
        return Some(error);
    }
    // One question can be what the Tracker fails on, but hardly all of them.
    let all_failed = errors.clone().filter(|error| error.is_of_source()).count() == answers.len();
    errors.next().filter(|_| all_failed)
}

/// The Projects at these paths that have a Tracker.
pub fn of_projects<'a>(config: &'a Config, paths: &[&'a str]) -> Vec<(&'a str, TrackerOf<'a>)> {
    paths
        .iter()
        .filter_map(|path| Some((*path, config.tracker(path)?)))
        .collect()
}

/// The adapter for a Project's Tracker with what the cache knows, unless the Tracker
/// said not to ask it for now.
pub fn connect_if_allowed(
    tracker: &TrackerOf,
    limit: Option<Limit>,
) -> Result<Box<dyn Tracker>, Error> {
    let cached = TrackerFile::of(tracker).load();
    let service = tracker.account.kind().name();
    match cached.standing.refusal(service, clock::now()) {
        Some(error) => Err(error),
        None => connect(tracker, cached.facts, limit),
    }
}

/// The adapter for a Project's Tracker, with the facts of the run before.
pub fn connect(
    tracker: &TrackerOf,
    facts: Option<Value>,
    limit: Option<Limit>,
) -> Result<Box<dyn Tracker>, Error> {
    let token = tracker
        .account
        .token()
        .map_err(|reason| Error::new(Kind::Auth, reason))?;
    Ok(match tracker.account.kind() {
        TrackerKind::Orbit => Box::new(orbit::Orbit::new(tracker, token, facts, limit)),
        TrackerKind::Linear => Box::new(linear::Linear::new(tracker, token, limit)),
        TrackerKind::Github => Box::new(github::Github::new(tracker, token, facts, limit)?),
    })
}

//! What moira asks of any Tracker. Each kind of Tracker has an adapter.

mod facts;
mod github;
mod linear;
mod orbit;

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::TrackerFile;
use crate::clock::{self, Time};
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
    /// The place of that state. None if moira didn't learn it.
    #[serde(default)]
    pub position: Option<Position>,
    /// Whether it is in the current cycle of its team or project. None if that has no
    /// current cycle, or moira didn't learn it.
    #[serde(default)]
    pub is_in_current_cycle: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// What else a Tracker says about an Issue, which only the dashboard shows. A part is
/// empty if the Tracker has no such thing, the Issue lacks it, or moira didn't learn it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Extra {
    #[serde(default)]
    pub priority: Option<Priority>,
    /// When it last changed, as the Tracker says.
    #[serde(default)]
    pub updated_at: Option<Time>,
    /// The names of its labels in the Tracker's order, of which moira may know only the
    /// first few.
    #[serde(default)]
    pub labels: Vec<String>,
    /// The names of those it is assigned to.
    #[serde(default)]
    pub assignees: Vec<String>,
}

/// How much an Issue matters, where its Tracker says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Urgent,
    High,
    Medium,
    Low,
}

impl Issue {
    pub fn set_state(&mut self, state: State) {
        self.state = state.name;
        self.native_kind = state.kind;
        self.position = Some(state.position);
    }
}

/// A state Issues can be in, as the Tracker has it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct State {
    pub id: String,
    pub name: String,
    /// The kind the Tracker itself gives it.
    pub kind: StateKind,
    #[serde(flatten)]
    pub position: Position,
}

/// The place of a state in its Tracker's own order.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Position {
    /// The stage of an Issue's life it counts in, where the Tracker has those.
    #[serde(default)]
    stage: Option<usize>,
    position: f64,
}

impl Position {
    pub const fn new(position: f64) -> Self {
        Self::in_stage(None, position)
    }

    pub const fn in_stage(stage: Option<usize>, position: f64) -> Self {
        Self { stage, position }
    }
}

impl Ord for Position {
    fn cmp(&self, other: &Self) -> Ordering {
        let by_stage = self.stage.cmp(&other.stage);
        by_stage.then(self.position.total_cmp(&other.position))
    }
}

impl PartialOrd for Position {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Position {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Position {}

/// The intents of moira, for the Tracker of one Project. Errors have one of the
/// kinds `auth`, `not_found`, `conflict`, `rate_limited` and `unavailable`.
pub trait Tracker: Send + Sync {
    fn get(&self, key: &str) -> Result<Issue, Error>;

    /// Reads several Issues. Once the Tracker itself fails, it doesn't ask for
    /// the rest, which then have the same error.
    fn get_many(&self, keys: &[String]) -> Answers<Issue> {
        ask_each(keys, |key| self.get(key))
    }

    /// The Issues assigned to me in its scope, done and cancelled ones included.
    fn list_mine(&self) -> Result<Vec<Issue>, Error>;

    /// Every Issue in its scope, done and cancelled ones included.
    fn list_all(&self) -> Result<Vec<Issue>, Error>;

    /// The Issue the Tracker itself ties to a branch, if it knows about branches.
    fn find_by_branch(&self, _branch: &str) -> Result<Option<Issue>, Error> {
        Ok(None)
    }

    /// The same for several branches. Once the Tracker itself fails, it doesn't ask
    /// for the rest, which then have the same error.
    fn find_by_branches(&self, branches: &[String]) -> Answers<Option<Issue>> {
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

/// What came of several questions.
pub struct Answers<T> {
    /// What was asked about, with its answer.
    pub each: Vec<(String, Result<T, Error>)>,
    /// Why the Tracker itself failed, so that there is no use in asking more.
    pub down: Option<Error>,
}

/// Asks about each of these, some at the same time, until the Tracker itself fails.
fn ask_each<T: Send>(
    asked: &[String],
    ask: impl Fn(&str) -> Result<T, Error> + Sync,
) -> Answers<T> {
    let mut each = Vec::new();
    let mut down: Option<Error> = None;
    for asked in asked.chunks(AT_ONCE) {
        if let Some(error) = &down {
            each.extend(asked.iter().map(|one| (one.clone(), Err(error.clone()))));
            continue;
        }
        each.extend(parallel::map(asked, |one| (one.clone(), ask(one))));
        // The last few can be too few to tell, so those before them count as well.
        let latest = each.len().saturating_sub(AT_ONCE);
        down = failure_of_tracker(&each[latest..]).cloned();
    }
    Answers { each, down }
}

/// Why the Tracker failed, and not just some of these questions.
fn failure_of_tracker<T>(answers: &[(String, Result<T, Error>)]) -> Option<&Error> {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks this many questions, of which those from `failing` on fail. Returns
    /// whether the Tracker is down.
    fn is_down(questions: usize, failing: usize) -> bool {
        let asked: Vec<String> = (0..questions).map(|at| at.to_string()).collect();
        let answers = ask_each(&asked, |one| {
            match one.parse::<usize>().unwrap() < failing {
                true => Ok(()),
                false => Err(Error::new(Kind::Unavailable, "502")),
            }
        });
        assert_eq!(answers.each.len(), questions);
        answers.down.is_some()
    }

    #[test]
    fn an_issue_cached_before_moira_knew_more_about_it_still_loads() {
        let cached = serde_json::json!({
            "key": "ENG-12",
            "title": "Fix the login",
            "url": "https://linear.app/lab/issue/ENG-12",
            "state": "Todo",
            "native_kind": "open",
            "position": {"stage": 2, "position": 2000.0},
            "is_in_current_cycle": true,
        });
        let issue: Issue = serde_json::from_value(cached).unwrap();
        assert_eq!(issue.key, "ENG-12");
        assert_eq!(issue.extra, Extra::default());
    }

    #[test]
    fn a_tracker_is_down_once_it_fails_on_many_questions_in_a_row() {
        for (questions, failing, down) in [
            (0, 0, false),
            (2, 0, true),
            (2, 1, false),
            // One failed question is alone in the last turn.
            (9, 8, false),
            // It answered at first.
            (16, 8, true),
            (24, 8, true),
        ] {
            assert_eq!(is_down(questions, failing), down, "{questions}, {failing}");
        }
    }
}

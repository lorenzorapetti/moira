//! Start: moving an Issue forward and assigning it to me. It is moira's only
//! write to a Tracker.

use std::time::{Duration, Instant};

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

use crate::cache::SourceFile;
use crate::clock;
use crate::config::{Config, StateKind, TrackerOf};
use crate::error::{Error, Kind};
use crate::links;
use crate::project;
use crate::state::Store;
use crate::tracker::{self, Issue, State};

/// How long a Start may take. It can run inside an action of Rex, which has
/// 30 s for everything.
const TIME: Duration = Duration::from_secs(5);

/// What the config says about the states of one Project's Issues.
pub struct Rules<'a> {
    config: &'a Config,
    /// The path of its main worktree.
    project: &'a str,
}

/// How one part of a Start went.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// The Tracker made the change.
    Done,
    Skipped(Skip),
    Failed(Error),
}

/// Why there was nothing to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Skip {
    /// The Issue is done.
    Done,
    Cancelled,
    /// It is in the state a Start moves it to.
    AlreadyThere,
    AlreadyFurther,
    AlreadyMine,
}

/// One part of a Start, before the Tracker is asked for it.
pub enum Step<T> {
    Needed(T),
    /// There is nothing to ask for, and this is how the part went.
    Settled(Outcome),
}

/// What a Start has to change in an Issue. Any Tracker can follow it.
pub struct Plan {
    /// To this state.
    pub moving: Step<State>,
    pub assigning: Step<()>,
}

/// What a Tracker did for a Start.
pub struct Started {
    /// The Issue as it is now.
    pub issue: Issue,
    pub moving: Outcome,
    pub assigning: Outcome,
}

/// What came of a Start, part by part. Empty without one.
#[derive(Default, Serialize)]
#[serde(transparent)]
pub struct Writes {
    parts: Vec<Write>,
    #[serde(skip)]
    key: String,
    /// The Tracker's name of the state the Issue is in now, if moira knows it.
    #[serde(skip)]
    state: Option<String>,
}

/// One part of a Start in the JSON contract.
struct Write {
    part: Part,
    outcome: Outcome,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Part {
    Move,
    Assign,
}

/// The result of `moira start`.
#[derive(Serialize)]
pub struct Report {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub key: String,
    pub writes: Writes,
    pub warnings: Vec<String>,
}

impl<'a> Rules<'a> {
    pub fn new(config: &'a Config, project: &'a str) -> Self {
        Self { config, project }
    }

    /// What to change in an Issue in this state. `find_target` looks for the
    /// `target` among the Tracker's states, if it matters.
    pub fn plan(
        &self,
        state: &State,
        is_mine: bool,
        find_target: impl FnOnce() -> Result<Option<State>, Error>,
    ) -> Result<Plan, Error> {
        if let Some(over) = self.over(state) {
            return Ok(Plan {
                moving: Step::Settled(Outcome::Skipped(over)),
                assigning: Step::Settled(Outcome::Skipped(over)),
            });
        }
        let moving = match find_target()? {
            None => Step::Settled(Outcome::Failed(self.no_target())),
            Some(target) => match self.reached(state, &target) {
                Some(skip) => Step::Settled(Outcome::Skipped(skip)),
                None => Step::Needed(target),
            },
        };
        let assigning = match is_mine {
            true => Step::Settled(Outcome::Skipped(Skip::AlreadyMine)),
            false => Step::Needed(()),
        };
        Ok(Plan { moving, assigning })
    }

    /// Why a Start leaves an Issue in this state alone, if its work is over.
    fn over(&self, state: &State) -> Option<Skip> {
        match self.place(state).1 {
            StateKind::Open | StateKind::Started => None,
            StateKind::Done => Some(Skip::Done),
            StateKind::Cancelled => Some(Skip::Cancelled),
        }
    }

    /// The state a Start moves to: the one the config names, or else the first
    /// one of a started kind.
    pub fn target(&self, states: &[State]) -> Option<State> {
        let mut started = states
            .iter()
            .filter(|state| self.place(state).1 == StateKind::Started);
        let state = match self.config.start_state(self.project) {
            Some(name) => started.find(|state| name.is(&state.name)),
            None => started.min_by_key(|state| state.position),
        };
        state.cloned()
    }

    /// The error for when there is no such state.
    fn no_target(&self) -> Error {
        let message = match self.config.start_state(self.project) {
            Some(name) => format!(
                "the start_state {} isn't a state of the Tracker with the kind started",
                name.as_str()
            ),
            None => "the Tracker has no state of the kind started, so set a start_state".to_owned(),
        };
        Error::new(Kind::Config, message)
    }

    /// Why an Issue in this state doesn't have to move to the target.
    fn reached(&self, state: &State, target: &State) -> Option<Skip> {
        if state.id == target.id {
            return Some(Skip::AlreadyThere);
        }
        // The Tracker's own order decides between states of one category.
        let place = |state: &State| (self.place(state).0, state.position);
        (place(state) >= place(target)).then_some(Skip::AlreadyFurther)
    }

    /// The place of the state's category in the order that means "forward",
    /// and its kind.
    fn place(&self, state: &State) -> (usize, StateKind) {
        let config = self.config;
        let category = config.state_category(self.project, &state.name, state.kind);
        let mut categories = config.state_categories.iter();
        let place = categories.position(|other| other == category);
        (place.expect("the category is in the list"), category.kind)
    }
}

impl<T> Step<T> {
    pub fn needed(&self) -> Option<&T> {
        match self {
            Self::Needed(what) => Some(what),
            Self::Settled(_) => None,
        }
    }

    /// How the part went, once the Tracker answered.
    pub fn outcome(self, answer: &Result<(), Error>) -> Outcome {
        match (self, answer) {
            (Self::Settled(outcome), _) => outcome,
            (Self::Needed(_), Ok(())) => Outcome::Done,
            (Self::Needed(_), Err(error)) => Outcome::Failed(error.clone()),
        }
    }
}

impl Outcome {
    /// Whether the Issue was left alone because it is done or cancelled.
    fn is_over(&self) -> bool {
        matches!(self, Self::Skipped(Skip::Done | Skip::Cancelled))
    }
}

impl Skip {
    fn text(self) -> &'static str {
        match self {
            Self::Done => "already done",
            Self::Cancelled => "already cancelled",
            Self::AlreadyThere => "already there",
            Self::AlreadyFurther => "already further",
            Self::AlreadyMine => "already mine",
        }
    }
}

impl Write {
    fn error(&self) -> Option<&Error> {
        match &self.outcome {
            Outcome::Failed(error) => Some(error),
            _ => None,
        }
    }
}

impl Writes {
    /// What was done or didn't have to be, for people. It leaves out what
    /// failed, and an Issue that is over.
    pub fn successes(&self) -> Vec<String> {
        let key = &self.key;
        let state = self.state.as_deref().unwrap_or_default();
        let describe = |write: &Write| {
            Some(match (write.part, &write.outcome) {
                (_, Outcome::Failed(_)) => return None,
                (_, outcome) if outcome.is_over() => return None,
                (Part::Move, Outcome::Done) => format!("Moved {key} to {state}"),
                (Part::Move, Outcome::Skipped(_)) => format!("{key} is already {state}"),
                (Part::Assign, Outcome::Done) => format!("Assigned {key} to you"),
                (Part::Assign, Outcome::Skipped(_)) => format!("{key} is already assigned to you"),
            })
        };
        self.parts.iter().filter_map(describe).collect()
    }

    /// What failed, for people. One reason for both parts is said once.
    pub fn failures(&self) -> Vec<String> {
        let key = &self.key;
        let parts = self.parts.iter();
        let failed: Vec<(Part, &str)> = parts
            .filter_map(|write| Some((write.part, write.error()?.message.as_str())))
            .collect();
        if let [(_, first), (_, second)] = failed[..]
            && first == second
        {
            return vec![format!("can't Start {key}: {first}")];
        }
        let describe = |(part, reason)| match part {
            Part::Move => format!("can't move {key} forward: {reason}"),
            Part::Assign => format!("can't assign {key} to you: {reason}"),
        };
        failed.into_iter().map(describe).collect()
    }

    /// What to say about an Issue left alone because it is done or cancelled.
    pub fn warning(&self) -> Option<String> {
        let state = self.state.as_deref()?;
        let warning = || format!("{} is already {state}", self.key);
        let mut parts = self.parts.iter();
        parts.any(|write| write.outcome.is_over()).then(warning)
    }
}

impl Serialize for Write {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let outcome = match (&self.outcome, self.part) {
            (Outcome::Done, Part::Move) => "moved".to_owned(),
            (Outcome::Done, Part::Assign) => "assigned".to_owned(),
            (Outcome::Skipped(why), _) => format!("skipped: {}", why.text()),
            (Outcome::Failed(error), _) => format!("failed: {}", error.message),
        };
        let mut write = serializer.serialize_struct("Write", 4)?;
        write.serialize_field("intent", "start")?;
        write.serialize_field("part", &self.part)?;
        write.serialize_field("outcome", &outcome)?;
        write.serialize_field("error_kind", &self.error().map(|error| error.kind))?;
        write.end()
    }
}

/// `moira start`: Starts an Issue without a Worktree. It never writes the state,
/// so it doesn't add the Project moira runs in either.
pub fn start(config: &Config, project: Option<&str>, key: &str) -> Result<Report, Error> {
    let state = Store::open()?.read()?;
    let project = project::find_for(config, &state, project, key)?;
    let key = links::parse_key(config, &project, key)?;
    let writes = run(config, &project, &key);
    let warnings = writes.warning().into_iter().collect();
    Ok(Report {
        project: project::name(config, &project).to_owned(),
        project_path: project,
        key,
        writes,
        warnings,
    })
}

/// Starts an Issue the user named, and caches it. A failure is in the result.
pub fn run(config: &Config, project: &str, key: &str) -> Writes {
    let source = config.tracker(project).expect("a key is of a Tracker");
    let (moving, assigning, state) = match ask(&source, &Rules::new(config, project), key) {
        Ok(started) => (started.moving, started.assigning, Some(started.issue.state)),
        Err(error) => (Outcome::Failed(error.clone()), Outcome::Failed(error), None),
    };
    let parts = [(Part::Move, moving), (Part::Assign, assigning)];
    let parts = parts.map(|(part, outcome)| Write { part, outcome });
    Writes {
        parts: parts.into(),
        key: key.to_owned(),
        state,
    }
}

fn ask(source: &TrackerOf, rules: &Rules, key: &str) -> Result<Started, Error> {
    let file = SourceFile::of(source);
    let until = Instant::now() + TIME;
    let began = clock::now();
    let tracker = tracker::connect(source.account, file.load().facts, Some(until))?;
    let started = tracker.start(key, rules);
    let has_changed = started.as_ref().is_ok_and(|started| {
        let parts = [&started.moving, &started.assigning];
        parts.iter().any(|part| matches!(part, Outcome::Done))
    });
    // A refresh that began before the change can have read the Issue as it was.
    let at = if has_changed { clock::now() } else { began };
    let issue = started.as_ref().map(|started| started.issue.clone());
    file.save_issue(key, at, issue.map_err(Clone::clone), tracker.facts());
    started
}

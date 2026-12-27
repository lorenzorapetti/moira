//! Start: moving an Issue forward and assigning it to me. It is moira's only
//! write to a Tracker.

use std::borrow::Cow;
use std::thread;
use std::time::Duration;

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

use crate::cache::TrackerFile;
use crate::clock;
use crate::config::{Config, StateKind, TrackerOf};
use crate::error::{Error, Kind};
use crate::http::{Limit, TIME_TO_ANSWER};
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
#[derive(Clone, Debug, PartialEq)]
pub enum Skip {
    /// The Issue is done.
    Done,
    Cancelled,
    /// It is in the state a Start moves it to.
    AlreadyThere,
    AlreadyFurther,
    AlreadyMine,
    /// It is this user's, and the Tracker has room for only one.
    AssignedTo(String),
    /// The Tracker has no states between open and closed here. This is what it
    /// calls them.
    NoStates(&'static str),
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

    /// What to change in an Issue in this state. `stays_assigned` is why not to
    /// assign it to me. `find_target` looks for the `target` among the Tracker's
    /// states, if it matters.
    pub fn plan(
        &self,
        state: &State,
        stays_assigned: Option<Skip>,
        find_target: impl FnOnce() -> Result<Option<State>, Error>,
    ) -> Result<Plan, Error> {
        self.plan_moving(state, stays_assigned, || {
            Ok(match find_target()? {
                None => Step::Settled(Outcome::Failed(self.no_target())),
                Some(target) => match self.reached(state, &target) {
                    Some(skip) => Step::Settled(Outcome::Skipped(skip)),
                    None => Step::Needed(target),
                },
            })
        })
    }

    /// The same for an Issue that can't be moved, for this reason.
    pub fn plan_assigning_only(
        &self,
        state: &State,
        stays_assigned: Option<Skip>,
        stays_there: Skip,
    ) -> Result<Plan, Error> {
        self.plan_moving(state, stays_assigned, || {
            Ok(Step::Settled(Outcome::Skipped(stays_there)))
        })
    }

    fn plan_moving(
        &self,
        state: &State,
        stays_assigned: Option<Skip>,
        moving: impl FnOnce() -> Result<Step<State>, Error>,
    ) -> Result<Plan, Error> {
        if let Some(over) = self.over(state) {
            return Ok(Plan {
                moving: Step::Settled(Outcome::Skipped(over.clone())),
                assigning: Step::Settled(Outcome::Skipped(over)),
            });
        }
        let moving = moving()?;
        let assigning = match stays_assigned {
            Some(skip) => Step::Settled(Outcome::Skipped(skip)),
            None => Step::Needed(()),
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

impl Plan {
    /// Has the Tracker change what is needed, if anything. `change` gets the
    /// state to move to, if any, and whether to assign the Issue to me. It
    /// returns the Issue as it is then, if the Tracker can say.
    pub fn follow(
        self,
        mut issue: Issue,
        change: impl FnOnce(Option<&State>, bool) -> Result<Option<Issue>, Error>,
    ) -> Started {
        let target = self.moving.needed();
        let assigns = self.assigning.needed().is_some();
        let answer = if target.is_some() || assigns {
            change(target, assigns).map(|changed| match (changed, target) {
                (Some(changed), _) => issue = changed,
                // The change is made, even if the Tracker can't say to what.
                (None, Some(target)) => issue.set_state(target.clone()),
                (None, None) => {}
            })
        } else {
            Ok(())
        };
        Started {
            issue,
            moving: self.moving.outcome(&answer),
            assigning: self.assigning.outcome(&answer),
        }
    }

    /// The same for a Tracker that needs a request for each part, so that one can
    /// fail alone. Each returns the Issue as it is then, if the Tracker can say.
    pub fn follow_apart(
        self,
        mut issue: Issue,
        move_to: impl FnOnce(&State) -> Result<Option<Issue>, Error>,
        assign: impl FnOnce() -> Result<Option<Issue>, Error>,
    ) -> Started {
        let moved: Result<(), Error> = self.moving.needed().map_or(Ok(()), |target| {
            match move_to(target)? {
                Some(moved) => issue = moved,
                None => issue.set_state(target.clone()),
            }
            Ok(())
        });
        let assigned = match &moved {
            // The next request would only be too many again.
            Err(error) if error.kind == Kind::RateLimited => Err(error.clone()),
            _ => self.assigning.needed().map_or(Ok(()), |()| {
                if let Some(assigned) = assign()? {
                    issue = assigned;
                }
                Ok(())
            }),
        };
        Started {
            issue,
            moving: self.moving.outcome(&moved),
            assigning: self.assigning.outcome(&assigned),
        }
    }
}

/// Starts an Issue, and once more if it changed in the meantime or the Tracker
/// rejected the change. `attempt` reads the Issue each time.
pub fn retry_conflict(attempt: impl Fn() -> Result<Started, Error>) -> Result<Started, Error> {
    retry_if(|error| error.kind == Kind::Conflict, attempt)
}

/// Starts an Issue, and once more if a part failed with an error like this.
/// `attempt` reads the Issue each time.
pub fn retry_if(
    is_worth_it: impl Fn(&Error) -> bool,
    attempt: impl Fn() -> Result<Started, Error>,
) -> Result<Started, Error> {
    let mut started = attempt()?;
    let parts = started.parts();
    let mut errors = parts.iter().filter_map(|part| part.error());
    let Some(kind) = errors
        .find(|error| is_worth_it(error))
        .map(|error| error.kind)
    else {
        return Ok(started);
    };
    match attempt() {
        Ok(mut again) => {
            // By now it only looks as if there had been nothing to do.
            for (part, old) in again.parts().into_iter().zip(started.parts()) {
                if matches!(old, Outcome::Done) {
                    *part = Outcome::Done;
                }
            }
            Ok(again)
        }
        Err(error) => {
            // What was done or skipped the first time stays that.
            for part in started.parts() {
                if part.error().is_some_and(|old| old.kind == kind) {
                    *part = Outcome::Failed(error.clone());
                }
            }
            Ok(started)
        }
    }
}

impl Started {
    fn parts(&mut self) -> [&mut Outcome; 2] {
        [&mut self.moving, &mut self.assigning]
    }
}

impl<T> Step<T> {
    fn needed(&self) -> Option<&T> {
        match self {
            Self::Needed(what) => Some(what),
            Self::Settled(_) => None,
        }
    }

    /// How the part went, once the Tracker answered.
    fn outcome(self, answer: &Result<(), Error>) -> Outcome {
        match (self, answer) {
            (Self::Settled(outcome), _) => outcome,
            (Self::Needed(_), Ok(())) => Outcome::Done,
            (Self::Needed(_), Err(error)) => Outcome::Failed(error.clone()),
        }
    }
}

impl Outcome {
    fn error(&self) -> Option<&Error> {
        match self {
            Self::Failed(error) => Some(error),
            _ => None,
        }
    }

    /// Whether the Issue was left alone because it is done or cancelled.
    fn is_over(&self) -> bool {
        matches!(self, Self::Skipped(Skip::Done | Skip::Cancelled))
    }
}

impl Skip {
    fn text(&self) -> Cow<'static, str> {
        match self {
            Self::Done => "already done".into(),
            Self::Cancelled => "already cancelled".into(),
            Self::AlreadyThere => "already there".into(),
            Self::AlreadyFurther => "already further".into(),
            Self::AlreadyMine => "already mine".into(),
            Self::AssignedTo(name) => format!("assigned to {name}").into(),
            Self::NoStates(states) => format!("no {states}").into(),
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
                (Part::Move, Outcome::Skipped(Skip::NoStates(states))) => {
                    format!("{key} stays {state}, since there are no {states}")
                }
                (Part::Move, Outcome::Skipped(_)) => format!("{key} is already {state}"),
                (Part::Assign, Outcome::Done) => format!("Assigned {key} to you"),
                (Part::Assign, Outcome::Skipped(Skip::AssignedTo(name))) => {
                    format!("{key} stays assigned to {name}")
                }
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
            .filter_map(|write| Some((write.part, write.outcome.error()?.message.as_str())))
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
        write.serialize_field("error_kind", &self.outcome.error().map(|error| error.kind))?;
        write.end()
    }
}

/// `moira start`: Starts an Issue without a Worktree. It never writes the state,
/// so it doesn't add the Project moira runs in either. Several Projects share the Issue.
pub fn start(config: &Config, projects: &[String], key: &str) -> Result<Report, Error> {
    let state = project::load(config, &Store::open()?)?;
    let projects = project::find_all_for(config, &state, projects, key)?;
    let project = projects[0].clone();
    let key = links::parse_key(config, &project, key)?;
    let mut others = projects.iter();
    if others.any(|other| !config.starts_alike(&project, other)) {
        let names = projects.iter().map(|path| project::name(config, path));
        let names: Vec<&str> = names.collect();
        let message = format!(
            "{} share {key} and Start it differently: make its Worktree to choose one of them",
            names.join(", ")
        );
        return Err(Error::new(Kind::Usage, message));
    }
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
    let file = TrackerFile::of(source);
    let limit = Limit {
        waits: true,
        ..Limit::within(TIME)
    };
    let cached = file.load();
    let service = source.account.kind().name();
    if let Some(error) = cached.standing.refusal(service, clock::now()) {
        // As with the Tracker's own answer, only a short wait is worth it.
        match error.retry_after {
            Some(wait) if wait + TIME_TO_ANSWER < TIME => thread::sleep(wait),
            _ => return Err(error),
        }
    }
    let began = clock::now();
    let tracker = tracker::connect(source, cached.facts, Some(limit))?;
    let started = tracker.start(key, rules);
    let has_changed = started.as_ref().is_ok_and(|started| {
        let parts = [&started.moving, &started.assigning];
        parts.iter().any(|part| matches!(part, Outcome::Done))
    });
    // A refresh that began before the change can have read the Issue as it was.
    let at = if has_changed { clock::now() } else { began };
    let issue = started.as_ref().map(|started| started.issue.clone());
    file.save_issue(key, at, issue.map_err(Clone::clone), tracker.facts());
    if let Ok(started) = &started {
        let failures = [started.moving.error(), started.assigning.error()];
        for error in failures.into_iter().flatten() {
            file.source_file().record_rate_limit(error);
        }
    }
    started
}

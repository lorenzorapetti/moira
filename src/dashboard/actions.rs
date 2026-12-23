//! What the actions of the dashboard do, in a thread of their own. Each reads the state
//! again first, because the rows can be some seconds old.

use std::path::Path;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::issue_branch::{self, Suggested};
use crate::links;
use crate::open::{self, ChosenSession, Destination, Request, Target};
use crate::parallel;
use crate::project;
use crate::rex;
use crate::session_link;
use crate::start::{self, Writes};
use crate::state::{State, Store};
use crate::wt::{Hook, Hooks, Wt};

/// What to say when a newer moira wrote the state.
pub const UPDATED: &str = "moira was updated, restart it";

/// A Worktree to open in a Tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Order {
    pub opening: Opening,
    pub hooks: Hooks,
}

/// A Worktree that was there when the user saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeAt {
    pub destination: Destination,
    pub path: String,
}

impl WorktreeAt {
    /// Fails if it is gone. The plugin and `open::open` would make it again.
    fn check(&self) -> Result<(), String> {
        let Destination { project, branch } = &self.destination;
        let found = project::worktree_at(Path::new(&self.path)).ok().flatten();
        if found.is_some_and(|(at, on)| at == *project && on == *branch) {
            Ok(())
        } else {
            Err(format!("The Worktree {branch} isn't there any more"))
        }
    }
}

/// Projects are given by their paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opening {
    /// One that is there.
    Worktree(WorktreeAt),
    /// A new one for an Issue without any.
    Issue {
        project: String,
        key: String,
        branch: String,
        /// All Projects that have the Issue. None of them may have a Worktree for it.
        sharing: Vec<String>,
    },
}

impl Opening {
    pub fn project(&self) -> &str {
        match self {
            Self::Worktree(worktree) => &worktree.destination.project,
            Self::Issue { project, .. } => project,
        }
    }

    pub fn branch(&self) -> &str {
        match self {
            Self::Worktree(worktree) => &worktree.destination.branch,
            Self::Issue { branch, .. } => branch,
        }
    }
}

/// An Issue to Start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToStart {
    /// Those the Issue can be for. Never empty, and several only without a Worktree.
    pub projects: Vec<String>,
    pub key: String,
    /// The Worktree whose stored link says so, if the user didn't choose the Issue itself.
    pub branch: Option<String>,
}

/// The Issue to find names for a branch for, and the Projects that can get it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameQuery {
    pub key: String,
    pub title: String,
    pub projects: Vec<String>,
}

/// What an action tells the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub text: String,
    pub is_problem: bool,
}

impl Said {
    pub fn fine(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_problem: false,
        }
    }

    pub fn problem(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_problem: true,
        }
    }

    /// The user cancelled the question where the Tab of this branch goes.
    pub fn no_tab(branch: &str) -> Self {
        Self::fine(format!("{branch} got no Tab, and its Worktree stays"))
    }
}

/// A session the user can choose for a Project.
pub struct SessionChoice {
    pub session: ChosenSession,
    pub label: String,
    /// The names of the other Projects that have it.
    pub used_by: Vec<String>,
}

/// What came of opening a Worktree.
pub enum Outcome {
    Over(Vec<Said>),
    /// Nothing was made, for this reason. The user can try again.
    Refused(String),
    /// The user has to say what to do with these hooks first.
    HooksNeeded {
        order: Order,
        hooks: Vec<Hook>,
    },
    /// The Worktree is there, and the user has to choose where its Tab goes.
    SessionNeeded {
        said: Vec<Said>,
        worktree: WorktreeAt,
        /// The Project's name.
        project: String,
        sessions: Vec<SessionChoice>,
    },
}

/// How opening a Worktree went, and what that changed.
pub struct Opened {
    pub outcome: Outcome,
    /// The path of the Project the Worktree is new in, if it is.
    pub new_in: Option<String>,
}

impl From<Outcome> for Opened {
    /// Nothing is new.
    fn from(outcome: Outcome) -> Self {
        Self {
            outcome,
            new_in: None,
        }
    }
}

/// What to say about an error.
pub fn describe(error: &Error) -> String {
    match error.kind {
        Kind::StateTooNew => UPDATED.to_owned(),
        _ => error.message.clone(),
    }
}

/// Makes or finds a Worktree and has the plugin open its Tab.
pub fn open(config: &Config, state: &State, order: Order) -> Opened {
    let refused = |reason: String| Outcome::Refused(reason).into();
    let target = match &order.opening {
        Opening::Worktree(worktree) => {
            if let Err(reason) = worktree.check() {
                return refused(reason);
            }
            Target::Branch(&worktree.destination.branch)
        }
        Opening::Issue {
            key,
            branch,
            sharing,
            ..
        } => {
            match find_worktree(config, state, sharing, key) {
                Err(error) => {
                    let reason = describe(&error);
                    return refused(format!("can't tell whether {key} has a Worktree: {reason}"));
                }
                Ok(Some(Destination { project, branch })) => {
                    let name = project::name(config, &project);
                    let text = format!("{key} got a Worktree in the meantime: {branch} in {name}");
                    return Outcome::Over(vec![Said::problem(text)]).into();
                }
                Ok(None) => {}
            }
            Target::NewFor { key, branch }
        }
    };
    let request = Request {
        target,
        project: Some(order.opening.project()),
        base: None,
        hooks: order.hooks,
        start: true,
        // Only once the Worktree is there, so that what came of it is said in any case.
        ask_rex: false,
    };
    let opened = match open::open(config, &request) {
        Ok(opened) => opened,
        Err(error) if error.kind == Kind::HooksNeedApproval => {
            let hooks = error.hooks;
            return Outcome::HooksNeeded { order, hooks }.into();
        }
        Err(error) => return refused(describe(&error)),
    };
    let said = describe_opened(&opened);
    let worktree = WorktreeAt {
        destination: opened.destination(),
        path: opened.path,
    };
    let project = worktree.destination.project.clone();
    Opened {
        outcome: go_to(config, worktree, said),
        new_in: opened.created.then_some(project),
    }
}

/// A Worktree for this Issue in any of these Projects, by a stored link or a guess, as the
/// rows count it.
fn find_worktree(
    config: &Config,
    state: &State,
    projects: &[String],
    key: &str,
) -> Result<Option<Destination>, Error> {
    let wt = Wt::find()?;
    let found = parallel::map(projects, |path| {
        let is_there = project::exists(Path::new(path));
        let Some(records) = state.projects.get(path).filter(|_| is_there) else {
            return Ok(None);
        };
        let listing = wt.list(path)?;
        let is_for_issue = |branch: &&str| {
            let link = links::of(config, path, records, branch);
            link.is_some_and(|link| link.key == key)
        };
        let branch = listing.branches().find(is_for_issue);
        Ok(branch.map(|branch| Destination {
            project: path.clone(),
            branch: branch.to_owned(),
        }))
    });
    let found: Vec<_> = found.into_iter().collect::<Result<_, Error>>()?;
    Ok(found.into_iter().flatten().next())
}

fn describe_opened(opened: &open::Opened) -> Vec<Said> {
    let created = format!("Created Worktree {}", opened.branch);
    let mut said: Vec<Said> = Vec::new();
    said.extend(opened.created.then(|| Said::fine(created)));
    said.extend(opened.writes.successes().into_iter().map(Said::fine));
    said.extend(opened.warnings.iter().cloned().map(Said::problem));
    said.extend(opened.writes.failures().into_iter().map(Said::problem));
    said
}

/// Has the plugin open the Tab, if it is clear where. `said` is about the Worktree.
fn go_to(config: &Config, worktree: WorktreeAt, mut said: Vec<Said>) -> Outcome {
    let destination = &worktree.destination;
    let project = destination.project.as_str();
    let no_tab = |mut said: Vec<Said>, error: &Error| {
        let reason = describe(error);
        said.push(Said::problem(format!("can't open a Tab: {reason}")));
        Outcome::Over(said)
    };
    let needs_session = match open::find_tab_and_session(destination) {
        Ok((tab, session)) => tab.is_none() && session.is_none(),
        Err(error) => return no_tab(said, &error),
    };
    if needs_session {
        let (session, likely) = match session_link::link(config, Some(project)) {
            Ok(linked) => (linked.session_id, linked.likely),
            // The user can still choose.
            Err(error) => {
                let reason = describe(&error);
                said.push(Said::problem(format!(
                    "can't compare the sessions: {reason}"
                )));
                (None, Vec::new())
            }
        };
        if session.is_none() {
            return match list_sessions(config, project, &likely) {
                Ok(sessions) => Outcome::SessionNeeded {
                    said,
                    project: project::name(config, project).to_owned(),
                    sessions,
                    worktree,
                },
                Err(error) => no_tab(said, &error),
            };
        }
    }
    said.extend(hand_off(destination, None));
    Outcome::Over(said)
}

/// The sessions to choose from for the Project at this path: the `likely` ones, a new
/// one and the others, as the plugin has them.
fn list_sessions(
    config: &Config,
    project: &str,
    likely: &[String],
) -> Result<Vec<SessionChoice>, Error> {
    let state = Store::open()?.read()?;
    let mut living = rex::sessions()?;
    let choice = |session: rex::Session| {
        let others = state.projects.iter();
        let others = others.filter(|(path, records)| {
            *path != project && records.session_id.as_ref() == Some(&session.id)
        });
        SessionChoice {
            used_by: others
                .map(|(path, _)| project::name(config, path).to_owned())
                .collect(),
            label: session.label,
            session: ChosenSession::Living(session.id),
        }
    };
    let mut choices = Vec::new();
    for id in likely {
        if let Some(at) = living.iter().position(|session| session.id == *id) {
            choices.push(choice(living.remove(at)));
        }
    }
    choices.push(SessionChoice {
        session: ChosenSession::New,
        label: "New session".to_owned(),
        used_by: Vec::new(),
    });
    choices.extend(living.into_iter().map(choice));
    Ok(choices)
}

/// Has the plugin open the Tab in the session the user chose, which can have taken long.
pub fn hand_off_to(worktree: &WorktreeAt, session: &ChosenSession) -> Vec<Said> {
    match worktree.check() {
        Ok(()) => hand_off(&worktree.destination, Some(session)),
        Err(reason) => vec![Said::problem(reason)],
    }
}

/// Has the plugin open the Tab, in this session if the Project has none.
fn hand_off(destination: &Destination, session: Option<&ChosenSession>) -> Vec<Said> {
    let branch = &destination.branch;
    match open::hand_off(destination, session) {
        Ok(None) => vec![Said::no_tab(branch)],
        Ok(Some(warnings)) if warnings.is_empty() => {
            vec![Said::fine(format!("Opened {branch}"))]
        }
        Ok(Some(warnings)) => warnings.into_iter().map(Said::problem).collect(),
        Err(error) => vec![Said::problem(error.message)],
    }
}

/// Starts an Issue, and says how each part went.
pub fn start(config: &Config, state: &State, to_start: &ToStart) -> Vec<Said> {
    let ToStart {
        projects,
        key,
        branch,
    } = to_start;
    let project = &projects[0];
    if projects
        .iter()
        .any(|other| !config.starts_alike(project, other))
    {
        let names = projects.iter().map(|path| project::name(config, path));
        let names: Vec<&str> = names.collect();
        let text = format!(
            "{} share {key} and Start it differently: make its Worktree to choose one of them",
            names.join(", ")
        );
        return vec![Said::problem(text)];
    }
    if let Some(branch) = branch {
        let records = state.projects.get(project);
        let linked = records.and_then(|records| records.issue_key(branch));
        if linked != Some(key) {
            let text = format!("{branch} isn't linked to {key} any more");
            return vec![Said::problem(text)];
        }
    }
    // The Project can have lost its Tracker since the link was stored.
    let writes = match links::parse_key(config, project, key) {
        Ok(key) => start::run(config, project, &key),
        Err(error) => return vec![Said::problem(error.message)],
    };
    describe_writes(&writes)
}

fn describe_writes(writes: &Writes) -> Vec<Said> {
    let fine = writes.successes().into_iter().chain(writes.warning());
    let failures = writes.failures().into_iter().map(Said::problem);
    fine.map(Said::fine).chain(failures).collect()
}

/// Names for the branch of an Issue.
pub struct NamesFound {
    pub query: NameQuery,
    pub suggested: Suggested,
    pub projects: Vec<InProject>,
}

/// What opening the Issue in one of the Projects comes with.
pub struct InProject {
    pub path: String,
    /// The branch still linked to the Issue, which goes before the suggested name.
    pub linked: Option<String>,
    /// Opening it Starts the Issue.
    pub starts: bool,
}

pub fn suggest(config: &Config, state: &State, query: NameQuery) -> NamesFound {
    let NameQuery {
        key,
        title,
        projects,
    } = &query;
    let in_project = |path: &String| InProject {
        path: path.clone(),
        linked: issue_branch::linked_branch(state, path, key),
        starts: config.starts_on_open(path),
    };
    NamesFound {
        suggested: issue_branch::suggest(config, projects, key, title),
        projects: projects.iter().map(in_project).collect(),
        query,
    }
}

//! `moira open`: makes or finds the Worktree of an Issue or a branch.

use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cache;
use crate::config::Config;
use crate::error::{Error, Kind};
use crate::issue_branch::{self, Asked, IssueBranch};
use crate::links;
use crate::project;
use crate::rex;
use crate::start::{self, Writes};
use crate::state::{self, State, Store};
use crate::wt::{Hooks, Switch, Switched, Wt};

/// What to open.
#[derive(Clone, Copy)]
pub enum Target<'a> {
    /// The key of an Issue, or else a branch.
    KeyOrBranch(&'a str),
    /// A branch, even one named like a key.
    Branch(&'a str),
    /// An Issue without a Worktree, and the branch the user chose for its first one.
    NewFor { key: &'a str, branch: &'a str },
}

pub struct Request<'a> {
    pub target: Target<'a>,
    /// A name or a path. Without one, it is the Project moira runs in.
    pub project: Option<&'a str>,
    /// Where a new branch starts, if not at the default branch.
    pub base: Option<&'a str>,
    pub hooks: Hooks,
    /// Start the Issue if its Worktree is new and the config doesn't say otherwise.
    pub start: bool,
    /// Ask Rex for the Tab to go to and the Project's session.
    pub ask_rex: bool,
}

#[derive(Serialize)]
pub struct Opened {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
    pub path: String,
    /// The Worktree is new.
    pub created: bool,
    /// The living Tab to go to. None too if `ask_rex` was off.
    pub tab: Option<Tab>,
    /// The Project's session, under the same conditions.
    pub session_id: Option<String>,
    /// What came of the Start. Its failures aren't in the warnings.
    pub writes: Writes,
    pub warnings: Vec<String>,
}

/// A Rex window that is a Worktree's Tab.
#[derive(Serialize)]
pub struct Tab {
    pub window_id: String,
    /// The session it is in, which isn't always the Project's.
    pub session_id: String,
}

/// The Worktree a Tab is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    /// The path of the Project.
    pub project: String,
    pub branch: String,
}

/// The session the user chose for a Project without one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChosenSession {
    New,
    /// One that is there, by its full ID.
    Living(String),
}

impl Opened {
    pub fn destination(&self) -> Destination {
        Destination {
            project: self.project_path.clone(),
            branch: self.branch.clone(),
        }
    }
}

/// Makes or finds the Worktree of an Issue or a branch.
pub fn open(config: &Config, request: &Request) -> Result<Opened, Error> {
    let store = Store::open()?;
    let (state, project, folder) = find_project(config, &store, request)?;
    let wt = Wt::find()?;
    let records = &state.projects[&project];
    let Chosen {
        branch,
        key,
        is_named,
        mut warnings,
    } = match request.target {
        Target::KeyOrBranch(text) => choose(config, &wt, &project, records, text)?,
        Target::Branch(branch) => Chosen::only_branch(branch),
        Target::NewFor { key, branch } => choose_new(config, &wt, &project, records, key, branch)?,
    };
    let branch = branch.as_str();
    project::check_branch_name(branch)?;
    // Before the switch, which would run hooks.
    project::check_not_main(&project, branch)?;
    let found = project::find_branch(&project, branch)?;
    let exists = found.here || found.on_a_remote;
    if exists && request.base.is_some() {
        warnings.push(format!(
            "{branch} already exists, so --base changes nothing"
        ));
    }

    let switch = Switch {
        branch,
        create: !exists,
        base: request.base.filter(|_| !exists),
        hooks: request.hooks,
    };
    let switched = wt
        .switch(&folder, &switch)
        .or_else(|error| recover(&wt, &project, &folder, &switch, error))?;
    warnings.extend(switched.failure.map(|error| error.message));
    if let Some(key) = &key {
        let seen = records.issue_key(branch);
        warnings.extend(links::store_opened(&store, &project, branch, key, seen));
    }
    // A branch opened by its own name isn't the user naming the Issue.
    let starts = switched.created && !is_named && request.start;
    let writes = match &key {
        Some(key) if starts && config.starts_on_open(&project) => start::run(config, &project, key),
        _ => Writes::default(),
    };
    // Mostly known since the branch was chosen.
    let is_new = |warning: &String| !warnings.contains(warning);
    let warning = writes.warning().filter(is_new);
    warnings.extend(warning);
    let (tab, session_id) = if request.ask_rex {
        let destination = Destination {
            project: project.clone(),
            branch: branch.to_owned(),
        };
        find_tab_and_session(&destination).map_err(|error| {
            for warning in warnings.iter().chain(&writes.failures()) {
                eprintln!("warning: {warning}");
            }
            let message = format!(
                "{}. The Worktree {branch} is at {}",
                error.message, switched.path
            );
            Error { message, ..error }
        })?
    } else {
        (None, None)
    };
    Ok(Opened {
        project: project::name(config, &project).to_owned(),
        branch: branch.to_owned(),
        path: switched.path,
        created: switched.created,
        tab,
        session_id,
        writes,
        warnings,
        project_path: project,
    })
}

/// What a target turned out to mean.
struct Chosen {
    branch: String,
    /// The Issue it is for, if the target says so.
    key: Option<String>,
    /// The branch has exactly the name the user typed, which looks like a key.
    is_named: bool,
    warnings: Vec<String>,
}

impl Chosen {
    fn only_branch(branch: &str) -> Self {
        Self {
            branch: branch.to_owned(),
            key: None,
            is_named: false,
            warnings: Vec::new(),
        }
    }
}

/// Chooses the branch for the key of an Issue, or else takes the text for a branch.
fn choose(
    config: &Config,
    wt: &Wt,
    project: &str,
    records: &state::Project,
    text: &str,
) -> Result<Chosen, Error> {
    let format = config.key_format(project);
    let Some(key) = format.and_then(|format| format.parse(text)) else {
        return Ok(Chosen::only_branch(text));
    };
    // A branch can be named like a key. Its own link says what it is for.
    let is_named = project::find_branch(project, text)?.here;
    let named = is_named.then_some(text);
    let linked = named.and_then(|branch| records.issue_key(branch));
    if linked.is_some_and(|linked| linked != key) {
        return Ok(Chosen::only_branch(text));
    }
    let asked = Asked {
        project,
        records,
        key: &key,
        named,
    };
    let IssueBranch { branch, warnings } = issue_branch::choose(config, wt, &asked)?;
    Ok(Chosen {
        branch,
        key: Some(key),
        is_named,
        warnings,
    })
}

/// Takes the branch the user chose for an Issue, if it isn't for something else.
fn choose_new(
    config: &Config,
    wt: &Wt,
    project: &str,
    records: &state::Project,
    key: &str,
    branch: &str,
) -> Result<Chosen, Error> {
    let key = links::parse_key(config, project, key)?;
    let asked = Asked {
        project,
        records,
        key: &key,
        named: None,
    };
    issue_branch::check_not_taken(&asked, branch)?;
    // A Start needs a new one.
    if wt.list(project)?.has_worktree(branch) {
        let message = format!(
            "{branch} already has a Worktree: choose another name, or link it to {key} with \
             `moira link` first"
        );
        return Err(Error::new(Kind::Usage, message));
    }
    Ok(Chosen {
        key: Some(key),
        ..Chosen::only_branch(branch)
    })
}

/// Has the Rex plugin go to the Tab of the Worktree or make one (ADR 0002). Returns what
/// the plugin couldn't do, or None if the user cancelled a question of it.
pub fn hand_off(
    destination: &Destination,
    session: Option<&ChosenSession>,
) -> Result<Option<Vec<String>>, Error> {
    let mut args = json!({
        "target": destination.branch,
        "as_branch": true,
        "project": destination.project,
        // They ran when the Worktree was made or found.
        "no_hooks": true,
    });
    if let Some(session) = session {
        args["session"] = json!(match session {
            ChosenSession::New => "new",
            ChosenSession::Living(id) => id,
        });
    }
    let failed =
        |reason: String| Error::new(Kind::RexUnavailable, format!("can't open a Tab: {reason}"));
    let stdout =
        rex::run_action("moira_open", &args).map_err(|unavailable| failed(unavailable.reason()))?;
    let result: Option<HandedOff> = serde_json::from_slice(&stdout)
        .map_err(|error| failed(format!("can't read the plugin's answer: {error}")))?;
    Ok(result.map(|result| result.warnings))
}

/// What the plugin's `moira_open` returns, as far as moira needs it.
#[derive(Deserialize)]
struct HandedOff {
    #[serde(default)]
    warnings: Vec<String>,
}

/// The Worktree's Tab used last, or else its oldest living one, and the Project's
/// session, if it is living. The records of closed Tabs stay, since Undo Close can
/// bring them back.
pub fn find_tab_and_session(
    destination: &Destination,
) -> Result<(Option<Tab>, Option<String>), Error> {
    let Destination { project, branch } = destination;
    // Read again, because the switch can have taken long.
    let state = Store::open()?.read()?;
    let Some(records) = state.projects.get(project) else {
        return Ok((None, None));
    };
    let tabs = records.tabs(branch);
    let mut ids: Vec<&str> = tabs.iter().map(String::as_str).collect();
    ids.extend(records.session_id.as_deref());
    let mut found = rex::find(&ids)?;
    // What is left after the Tabs is the Project's session, if it has one.
    let session = found.split_off(tabs.len()).pop().flatten();
    let living = tabs.iter().zip(found).filter_map(|(window, session)| {
        Some(Tab {
            window_id: window.clone(),
            session_id: session?,
        })
    });
    // Only the daemon knows it.
    let used = cache::load_used_windows();
    let last = used.iter().find(|window| tabs.contains(window));
    Ok((choose_tab(living.collect(), last), session))
}

/// The Tab used last, if it is among the living ones, which are the oldest first. If
/// it is closed, the oldest one wins, and not the one used before it.
fn choose_tab(mut living: Vec<Tab>, last: Option<&String>) -> Option<Tab> {
    let position = living.iter().position(|tab| Some(&tab.window_id) == last);
    (!living.is_empty()).then(|| living.swap_remove(position.unwrap_or(0)))
}

/// Looks again after `wt switch` failed without naming a worktree: there may be
/// one all the same, or hooks to approve. The exit codes and messages of `wt`
/// can't tell, since they change between versions.
fn recover(
    wt: &Wt,
    project: &str,
    folder: &Path,
    switch: &Switch,
    error: Error,
) -> Result<Switched, Error> {
    let Ok(listing) = wt.list(project) else {
        return Err(error);
    };
    let found = listing
        .worktrees
        .into_iter()
        .find(|worktree| worktree.branch == switch.branch && Path::new(&worktree.path).exists());
    if switch.hooks == Hooks::Approved {
        // Without an answer, the error from the switch still says what is wrong.
        let hooks = wt
            .unapproved_hooks(folder, found.is_none())
            .unwrap_or_default();
        if !hooks.is_empty() {
            return Err(Error::hooks_need_approval(hooks));
        }
    }
    match found {
        // Someone else made it at the same time, or a hook failed before the switch.
        Some(worktree) => Ok(Switched {
            path: worktree.path,
            created: false,
            failure: Some(error),
        }),
        None => Err(error),
    }
}

/// The state, the path of the Project to open the Worktree in, and the folder
/// to run `wt` in: the current one if it is in that Project, so that a base
/// such as `@` means what the user sees.
fn find_project(
    config: &Config,
    store: &Store,
    request: &Request,
) -> Result<(State, String, PathBuf), Error> {
    let (state, path, is_current) = match request.target {
        Target::Branch(_) => project::choose(config, store, request.project)?,
        Target::KeyOrBranch(key) | Target::NewFor { key, .. } => {
            project::choose_for(config, store, request.project, key)?
        }
    };
    if !project::exists(Path::new(&path)) {
        let message = format!("the Project at {path} is missing");
        return Err(Error::new(Kind::NotAProject, message));
    }
    let folder = env::current_dir()
        .ok()
        .filter(|_| is_current)
        .unwrap_or_else(|| PathBuf::from(&path));
    Ok((state, path, folder))
}

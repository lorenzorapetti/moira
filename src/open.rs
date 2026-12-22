//! `moira open`: makes or finds the Worktree of a branch.

use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::project;
use crate::rex;
use crate::state::Store;
use crate::wt::{Hooks, Switch, Switched, Wt};

pub struct Request<'a> {
    pub branch: &'a str,
    /// A name or a path. Without one, it is the Project moira runs in.
    pub project: Option<&'a str>,
    /// Where a new branch starts, if not at the default branch.
    pub base: Option<&'a str>,
    pub hooks: Hooks,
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
    pub warnings: Vec<String>,
}

/// A Rex window that is a Worktree's Tab.
#[derive(Serialize)]
pub struct Tab {
    pub window_id: String,
    /// The session it is in, which isn't always the Project's.
    pub session_id: String,
}

/// Makes or finds the Worktree of a branch.
pub fn open(config: &Config, request: &Request) -> Result<Opened, Error> {
    let branch = request.branch;
    project::check_branch_name(branch)?;
    let store = Store::open()?;
    let (project, folder) = find_project(config, &store, request.project)?;
    let unreadable = |reason| {
        let message = format!("can't read the branches of {project}: {reason}");
        Error::new(Kind::NotAProject, message)
    };
    // Before the switch, which would run hooks.
    if project::main_branch(&project)
        .map_err(unreadable)?
        .as_deref()
        == Some(branch)
    {
        let message = format!("{branch} is checked out in the Project's main worktree, {project}");
        return Err(Error::new(Kind::Usage, message));
    }
    let exists = project::has_branch(&project, branch).map_err(unreadable)?;
    let mut warnings = Vec::new();
    if exists && request.base.is_some() {
        warnings.push(format!(
            "{branch} already exists, so --base changes nothing"
        ));
    }

    let wt = Wt::find()?;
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
    let (tab, session_id) = if request.ask_rex {
        find_tab_and_session(&store, &project, branch).map_err(|error| {
            for warning in &warnings {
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
        warnings,
        project_path: project,
    })
}

/// Has the Rex plugin go to the Worktree's Tab or make one (ADR 0002). Returns
/// what the plugin couldn't do.
pub fn hand_off(opened: &Opened) -> Result<Vec<String>, Error> {
    let args = json!({
        "target": opened.branch,
        "project": opened.project_path,
        // They ran when the Worktree was made or found.
        "no_hooks": true,
    });
    let failed =
        |reason: String| Error::new(Kind::RexUnavailable, format!("can't open a Tab: {reason}"));
    let stdout =
        rex::run_action("moira_open", &args).map_err(|unavailable| failed(unavailable.reason()))?;
    // Null if the user cancelled a question of the plugin.
    let result: Option<HandedOff> = serde_json::from_slice(&stdout)
        .map_err(|error| failed(format!("can't read the plugin's answer: {error}")))?;
    Ok(result.map(|result| result.warnings).unwrap_or_default())
}

/// What the plugin's `moira_open` returns, as far as moira needs it.
#[derive(Deserialize)]
struct HandedOff {
    #[serde(default)]
    warnings: Vec<String>,
}

/// The Worktree's oldest living Tab and the Project's session, if it is living.
/// The records of closed Tabs stay, since Undo Close can bring them back.
fn find_tab_and_session(
    store: &Store,
    project: &str,
    branch: &str,
) -> Result<(Option<Tab>, Option<String>), Error> {
    // Read again, because the switch can have taken long.
    let state = store.read()?;
    let Some(records) = state.projects.get(project) else {
        return Ok((None, None));
    };
    let tabs = records.tabs(branch);
    let mut ids: Vec<&str> = tabs.iter().map(String::as_str).collect();
    ids.extend(records.session_id.as_deref());
    let mut found = rex::find(&ids)?;
    // What is left after the Tabs is the Project's session, if it has one.
    let session = found.split_off(tabs.len()).pop().flatten();
    // The daemon will know which Tab was used last. Until then the oldest wins.
    let tab = tabs.iter().zip(found).find_map(|(window, session)| {
        Some(Tab {
            window_id: window.clone(),
            session_id: session?,
        })
    });
    Ok((tab, session))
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

/// The path of the Project to open the Worktree in, and the folder to run `wt`
/// in: the current one if it is in that Project, so that a base such as `@`
/// means what the user sees.
fn find_project(
    config: &Config,
    store: &Store,
    argument: Option<&str>,
) -> Result<(String, PathBuf), Error> {
    let (_, path, is_current) = project::choose(config, store, argument)?;
    if !project::exists(Path::new(&path)) {
        let message = format!("the Project at {path} is missing");
        return Err(Error::new(Kind::NotAProject, message));
    }
    let folder = env::current_dir()
        .ok()
        .filter(|_| is_current)
        .unwrap_or_else(|| PathBuf::from(&path));
    Ok((path, folder))
}

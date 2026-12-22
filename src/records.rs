//! `moira tab` and `moira session`: the records of a Project's Tabs and session.

use serde::Serialize;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::project;
use crate::rex;
use crate::state::{State, Store};

#[derive(Serialize)]
pub struct TabRecorded {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
    pub window_id: String,
}

#[derive(Serialize)]
pub struct SessionRecorded {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    /// The Project's session now, which isn't always the one asked for.
    pub session_id: String,
}

/// Records a window as a Tab of the branch's Worktree, and drops the records
/// of that Worktree's closed Tabs.
pub fn record_tab(
    config: &Config,
    project: Option<&str>,
    branch: &str,
    window: &str,
) -> Result<TabRecorded, Error> {
    project::check_branch_name(branch)?;
    let store = Store::open()?;
    let (state, project, _) = project::choose(config, &store, project)?;
    let tab = NewTab {
        project,
        branch: branch.to_owned(),
        window: window.to_owned(),
        can_move: true,
        is_new_project: false,
    };
    if !add_tab(&store, &state, &tab)? {
        return Err(unknown("window", window));
    }
    Ok(TabRecorded {
        project: project::name(config, &tab.project).to_owned(),
        branch: tab.branch,
        window_id: tab.window,
        project_path: tab.project,
    })
}

/// A window to record as a Tab.
pub struct NewTab {
    /// The Project's path.
    pub project: String,
    pub branch: String,
    pub window: String,
    /// Whether it leaves the Worktree it is already a Tab of. If not, it stays there.
    pub can_move: bool,
    /// Whether only the config names its Project so far, so that it gets registered.
    pub is_new_project: bool,
}

/// Records a Tab in the `store`, which held `state` just now, and drops the closed
/// ones of its Worktree. Returns whether the window is a Tab now: it isn't if Rex
/// doesn't have it, or if the Project is neither registered nor new.
pub fn add_tab(store: &Store, state: &State, tab: &NewTab) -> Result<bool, Error> {
    let NewTab {
        project,
        branch,
        window,
        can_move,
        is_new_project,
    } = tab;
    let records = state.projects.get(project);
    if records.is_none() && !is_new_project {
        return Ok(false);
    }
    let recorded = records.map_or(&[][..], |records| records.tabs(branch));
    // Not another Tab, so the closed ones stay too.
    if recorded.iter().any(|tab| tab == window) {
        return Ok(true);
    }
    let mut ids = vec![window.as_str()];
    ids.extend(recorded.iter().map(String::as_str));
    let found = rex::find(&ids)?;
    if found[0].is_none() {
        return Ok(false);
    }
    let closed: Vec<&str> = ids
        .iter()
        .zip(&found)
        .filter(|(_, session)| session.is_none())
        .map(|(id, _)| *id)
        .collect();
    let state = store.update(|state| {
        // Another process can have changed any of it since the check.
        let is_known = *is_new_project || state.projects.contains_key(project);
        if !is_known || (!can_move && state.has_tab(window)) {
            return;
        }
        state.drop_tab(window);
        let project = state.project_mut(project);
        let worktrees = &mut project.worktrees;
        let tabs = &mut worktrees.entry(branch.clone()).or_default().tabs;
        tabs.retain(|tab| !closed.contains(&tab.as_str()));
        tabs.push(window.clone());
    })?;
    Ok(state.has_tab(window))
}

/// Makes this the Project's session, unless the one it has is still living.
pub fn record_session(
    config: &Config,
    project: Option<&str>,
    session: &str,
) -> Result<SessionRecorded, Error> {
    let store = Store::open()?;
    let (state, project, _) = project::choose(config, &store, project)?;
    let old = state.projects[&project].session_id.as_deref();
    let old = old.filter(|old| *old != session);
    let mut ids = vec![session];
    ids.extend(old);
    let found = rex::find(&ids)?;
    if found[0].is_none() {
        return Err(unknown("session", session));
    }
    let gone = old.filter(|_| found[1].is_none());
    let state = store.update(|state| {
        state.project_mut(&project).record_session(session, gone);
    })?;
    let recorded = state.projects[&project].session_id.as_deref();
    Ok(SessionRecorded {
        project: project::name(config, &project).to_owned(),
        session_id: recorded.unwrap_or(session).to_owned(),
        project_path: project,
    })
}

/// Makes this the Project's session, whatever it was before.
pub fn use_session(
    config: &Config,
    project: Option<&str>,
    session: &str,
) -> Result<SessionRecorded, Error> {
    let store = Store::open()?;
    let (_, project, _) = project::choose(config, &store, project)?;
    if rex::find(&[session])?[0].is_none() {
        return Err(unknown("session", session));
    }
    store.update(|state| {
        state.project_mut(&project).session_id = Some(session.to_owned());
    })?;
    Ok(SessionRecorded {
        project: project::name(config, &project).to_owned(),
        session_id: session.to_owned(),
        project_path: project,
    })
}

fn unknown(what: &str, id: &str) -> Error {
    Error::new(Kind::Usage, format!("Rex has no {what} {id}"))
}

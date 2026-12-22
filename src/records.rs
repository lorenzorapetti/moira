//! `moira tab` and `moira session`: the records of a Project's Tabs and session.

use serde::Serialize;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::project;
use crate::rex;
use crate::state::{self, Store};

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
    if !add_tab(&store, &state.projects[&project], &project, branch, window)? {
        return Err(unknown("window", window));
    }
    Ok(TabRecorded {
        project: project::name(config, &project).to_owned(),
        branch: branch.to_owned(),
        window_id: window.to_owned(),
        project_path: project,
    })
}

/// Does that for the Project at this path, of which `records` are known. Returns
/// false if Rex doesn't have the window.
pub fn add_tab(
    store: &Store,
    records: &state::Project,
    project: &str,
    branch: &str,
    window: &str,
) -> Result<bool, Error> {
    let recorded = records.tabs(branch);
    // Not another Tab, so the closed ones stay too.
    if recorded.iter().any(|tab| tab == window) {
        return Ok(true);
    }
    let mut ids = vec![window];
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
    store.update(|state| {
        let worktrees = &mut state.project_mut(project).worktrees;
        let tabs = &mut worktrees.entry(branch.to_owned()).or_default().tabs;
        // Another process can have recorded more since the check.
        tabs.retain(|tab| !closed.contains(&tab.as_str()));
        if !tabs.iter().any(|tab| tab == window) {
            tabs.push(window.to_owned());
        }
    })?;
    Ok(true)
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
        let recorded = &mut state.project_mut(&project).session_id;
        // Another process can have recorded one since the check. The first wins.
        if recorded.is_none() || recorded.as_deref() == gone {
            *recorded = Some(session.to_owned());
        }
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

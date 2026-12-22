//! `moira session link`: finds the Rex session of a Project by the folders of its
//! panes, never by its name.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::Serialize;

use crate::config::Config;
use crate::error::Error;
use crate::parallel;
use crate::project;
use crate::rex::{self, Window};
use crate::state::Store;

#[derive(Serialize)]
pub struct SessionLinked {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    /// The Project's living session, which it can have had before. None if the user
    /// has to choose.
    pub session_id: Option<String>,
    /// The sessions to offer first then, the likeliest first.
    pub likely: Vec<String>,
}

/// Gives a Project without a living session the only one that has all its panes in the
/// Project, unless another Project uses that one: only the user makes them share it.
pub fn link(config: &Config, project: Option<&str>) -> Result<SessionLinked, Error> {
    let store = Store::open()?;
    let (state, path, _) = project::choose(config, &store, project)?;
    let linked = |session_id, likely| SessionLinked {
        project: project::name(config, &path).to_owned(),
        project_path: path.clone(),
        session_id,
        likely,
    };
    let old = state.projects[&path].session_id.as_deref();
    if let Some(old) = old
        && rex::find(&[old])?[0].is_some()
    {
        return Ok(linked(Some(old.to_owned()), Vec::new()));
    }
    let Matches { full, partial } = compare(&path, &rex::windows(None)?);
    if let [only] = &full[..] {
        let state = store.update(|state| {
            let mut projects = state.projects.values();
            // The Project itself doesn't have it, or it would be living.
            let is_used = projects.any(|other| other.session_id.as_ref() == Some(only));
            if !is_used {
                state.project_mut(&path).record_session(only, old);
            }
        })?;
        let recorded = state.projects[&path].session_id.as_deref();
        if let Some(session) = recorded.filter(|recorded| Some(*recorded) != old) {
            return Ok(linked(Some(session.to_owned()), Vec::new()));
        }
    }
    Ok(linked(None, [full, partial].concat()))
}

/// The sessions with panes in a Project, in Rex's order.
struct Matches {
    /// Those that have all their panes there.
    full: Vec<String>,
    /// Those that also have some elsewhere, or where moira can't tell.
    partial: Vec<String>,
}

/// Compares the sessions of these windows, which are all there are, with the Project at
/// this path.
fn compare(project: &str, windows: &[Window]) -> Matches {
    let folders: HashSet<&Path> = windows
        .iter()
        .flat_map(|window| window.folders.iter().map(AsRef::as_ref))
        .collect();
    let folders: Vec<&Path> = folders.into_iter().collect();
    // Git is asked about each, since a repo can be inside the folder of another one. A
    // folder it can't tell about, such as a deleted one, counts as elsewhere.
    let is_inside = parallel::map(&folders, |folder| {
        let main = project::main_worktree(folder).ok().flatten();
        main.as_deref() == Some(project)
    });
    let is_inside: HashMap<&Path, bool> = folders.into_iter().zip(is_inside).collect();

    let mut sessions: Vec<(&str, Panes)> = Vec::new();
    for window in windows {
        let id = window.session_id.as_str();
        let position = sessions.iter().position(|(known, _)| *known == id);
        let position = position.unwrap_or_else(|| {
            sessions.push((id, Panes::default()));
            sessions.len() - 1
        });
        let panes = &mut sessions[position].1;
        panes.are_elsewhere |= window.has_unknown;
        for folder in &window.folders {
            if is_inside[folder.as_path()] {
                panes.are_inside = true;
            } else {
                panes.are_elsewhere = true;
            }
        }
    }
    sessions.retain(|(_, panes)| panes.are_inside);
    let (partial, full): (Vec<_>, Vec<_>) = sessions
        .into_iter()
        .partition(|(_, panes)| panes.are_elsewhere);
    let ids = |sessions: Vec<(&str, Panes)>| {
        let ids = sessions.into_iter().map(|(id, _)| id.to_owned());
        ids.collect()
    };
    Matches {
        full: ids(full),
        partial: ids(partial),
    }
}

/// Where a session has panes, seen from a Project. Both can be true.
#[derive(Default)]
struct Panes {
    are_inside: bool,
    are_elsewhere: bool,
}

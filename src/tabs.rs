//! What is in the Tabs of a Worktree, and closing them once it is removed.

use std::path::Path;

use crate::rex::{self, Agent, OpenTab, Pane, Unavailable};

/// The Tabs among these windows that are open. None if Rex isn't running, and why if it
/// can't tell. Without any, Rex isn't asked.
pub fn read(windows: &[String]) -> Result<Option<Vec<OpenTab>>, String> {
    if windows.is_empty() {
        return Ok(Some(Vec::new()));
    }
    match rex::open_tabs(windows) {
        Ok(tabs) => Ok(Some(tabs)),
        Err(Unavailable::NotRunning) => Ok(None),
        Err(Unavailable::CantTell(reason)) => Err(reason),
    }
}

/// Says which Agent works or waits for the user in these Tabs, if one does.
pub fn describe_active_agent<'a>(tabs: impl IntoIterator<Item = &'a OpenTab>) -> Option<String> {
    let mut agents = tabs
        .into_iter()
        .flat_map(|tab| &tab.panes)
        .flat_map(|pane| &pane.agents);
    agents.find_map(|agent| {
        let doing = match agent.state.as_str() {
            "working" => "is working",
            "blocked" => "waits for you",
            _ => return None,
        };
        Some(format!("{} {doing} in its Tab", name(agent)))
    })
}

/// The programs in these Tabs that would end with the Worktree at this path, in words for
/// the user.
pub fn list_programs(path: &str, tabs: &[&OpenTab]) -> Vec<String> {
    let closing = tabs
        .iter()
        .filter(|tab| why_it_stays(tab, Some(Path::new(path))).is_none());
    closing.flat_map(|tab| describe_programs(tab)).collect()
}

/// The programs in this Tab, in words for the user. Shells don't count.
fn describe_programs(tab: &OpenTab) -> Vec<String> {
    let mut programs = Vec::new();
    for pane in &tab.panes {
        let agents = pane.agents.iter();
        let agents = agents.map(|agent| format!("{} ({})", name(agent), agent.state));
        for program in agents.chain(pane.program.clone()) {
            if !programs.contains(&program) {
                programs.push(program);
            }
        }
    }
    programs
}

fn name(agent: &Agent) -> &str {
    agent.app.as_deref().unwrap_or("a program")
}

/// Why this Tab has to stay open when the Worktree is removed: it also has a pane outside
/// the Worktree's folder. Once that folder is gone, `path` can be None.
fn why_it_stays(tab: &OpenTab, path: Option<&Path>) -> Option<String> {
    let pane = tab.panes.iter().find(|pane| is_outside(pane, path))?;
    let place = match &pane.folder {
        Some(folder) => format!("in {}", folder.display()),
        None => "outside the Worktree".to_owned(),
    };
    Some(format!("{} stays open: it also has a pane {place}", tab.id))
}

/// What to do with the Tabs of a removed Worktree.
#[derive(Default)]
pub struct ToClose {
    pub tabs: Vec<OpenTab>,
    /// Why the others stay open, in words for the user.
    pub warnings: Vec<String>,
    /// Then nobody knows whether they are closed.
    pub is_rex_stopped: bool,
}

/// Looks which of these windows to close. The Worktree was at this path, if it is known.
pub fn find_to_close(windows: &[String], path: Option<&Path>) -> ToClose {
    let mut found = ToClose::default();
    match read(windows) {
        Ok(Some(open)) => {
            for tab in open {
                match why_it_stays(&tab, path) {
                    Some(why) => found.warnings.push(why),
                    None => found.tabs.push(tab),
                }
            }
        }
        Ok(None) => found.is_rex_stopped = true,
        Err(reason) => found
            .warnings
            .push(cant_close(&windows.join(", "), &reason)),
    }
    found
}

fn is_outside(pane: &Pane, path: Option<&Path>) -> bool {
    let Some(folder) = &pane.folder else {
        return pane.is_elsewhere;
    };
    // This is how Linux names a deleted one.
    let name = folder.to_string_lossy();
    let was_in = |path| Path::new(name.trim_end_matches(" (deleted)")).starts_with(path);
    if path.is_some_and(was_in) {
        return false;
    }
    // Before `wt` deletes a folder in the background, it moves it to `.git/wt/trash`.
    let is_in_trash = name.contains("/wt/trash/");
    // If moira can't look, it could still be there.
    !is_in_trash && folder.try_exists().unwrap_or(true)
}

/// What came of closing Tabs.
#[derive(Default)]
pub struct Closed {
    /// The IDs of the windows that are closed now.
    pub tabs: Vec<String>,
    /// What went wrong, in words for the user.
    pub warnings: Vec<String>,
    /// Then nobody knows whether they are closed.
    pub is_rex_stopped: bool,
}

/// Closes these Tabs. One that is closed already is fine.
pub fn close(tabs: &[OpenTab]) -> Closed {
    if tabs.is_empty() {
        return Closed::default();
    }
    let ids: Vec<&str> = tabs.iter().map(|tab| tab.id.as_str()).collect();
    let failed = match rex::close(&ids) {
        Ok(failed) => failed,
        Err(Unavailable::NotRunning) => {
            return Closed {
                is_rex_stopped: true,
                ..Closed::default()
            };
        }
        Err(Unavailable::CantTell(reason)) => {
            return Closed {
                warnings: vec![cant_close(&ids.join(", "), &reason)],
                ..Closed::default()
            };
        }
    };
    let is_closed = |id: &&str| !failed.iter().any(|tab| tab.id == *id);
    Closed {
        tabs: ids
            .into_iter()
            .filter(is_closed)
            .map(str::to_owned)
            .collect(),
        warnings: failed
            .iter()
            .map(|tab| cant_close(&tab.id, &tab.reason))
            .collect(),
        is_rex_stopped: false,
    }
}

/// The warning about Tabs that stay open although they shouldn't.
fn cant_close(tabs: &str, reason: &str) -> String {
    format!("can't close {tabs}: {reason}")
}

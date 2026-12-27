//! What is in the Tabs of a Worktree, and closing them once it is removed.

use std::path::Path;

use crate::rex::{self, OpenTab, Pane, Unavailable};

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
        let app = agent.app.as_deref().unwrap_or("a program");
        Some(format!("{app} {doing} in its Tab"))
    })
}

/// The programs in this Tab, in words for the user. Shells don't count.
pub fn describe_programs(tab: &OpenTab) -> Vec<String> {
    let mut programs = Vec::new();
    for pane in &tab.panes {
        let agents = pane.agents.iter().map(|agent| {
            let app = agent.app.as_deref().unwrap_or("a program");
            format!("{app} ({})", agent.state)
        });
        for program in agents.chain(pane.program.clone()) {
            if !programs.contains(&program) {
                programs.push(program);
            }
        }
    }
    programs
}

/// Why this Tab has to stay open when the Worktree is removed: it also has a pane outside
/// the Worktree's folder. Once that folder is gone, `path` can be None.
pub fn why_it_stays(tab: &OpenTab, path: Option<&Path>) -> Option<String> {
    let pane = tab.panes.iter().find(|pane| is_outside(pane, path))?;
    let place = match &pane.folder {
        Some(folder) => format!("in {}", folder.display()),
        None => "outside the Worktree".to_owned(),
    };
    Some(format!("{} stays open: it also has a pane {place}", tab.id))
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

/// Closes these Tabs. Returns what went wrong, in words for the user. One that is closed
/// already is fine, and so is a Rex that isn't running any more.
pub fn close(tabs: &[&str]) -> Vec<String> {
    if tabs.is_empty() {
        return Vec::new();
    }
    match rex::close(tabs) {
        Ok(failed) => failed
            .into_iter()
            .map(|tab| format!("can't close {}: {}", tab.id, tab.reason))
            .collect(),
        Err(Unavailable::NotRunning) => Vec::new(),
        Err(Unavailable::CantTell(reason)) => {
            vec![format!("can't close {}: {reason}", tabs.join(", "))]
        }
    }
}

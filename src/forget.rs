//! `moira forget`: dropping what moira recorded about a Worktree that is gone. The
//! `post-remove` hook of worktrunk runs it, sometimes late or while cleanup does the same.

use std::path::Path;

use serde::Serialize;

use crate::config::Config;
use crate::error::Error;
use crate::project;
use crate::reconcile::{self, Stale};
use crate::state::{State, Store};
use crate::tabs;
use crate::wt::Wt;

pub struct Request<'a> {
    /// The Project, if not the one moira runs in.
    pub project: Option<&'a str>,
    pub branch: &'a str,
    /// Forget the Issue Link too if the branch is still there.
    pub unlink: bool,
    pub close_tabs: bool,
}

/// What was forgotten. All of it can be empty.
#[derive(Serialize)]
pub struct Forgotten {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
    /// The branch has a Worktree, so nothing was forgotten.
    pub has_worktree: bool,
    /// The IDs of the windows that aren't its Tabs any more.
    pub tabs: Vec<String>,
    /// The key in the Issue Link that is gone.
    pub issue: Option<String>,
    /// The IDs of the windows it closed, as far as they were open.
    pub closed_tabs: Vec<String>,
    /// What went wrong with the Tabs, in words for the user.
    pub warnings: Vec<String>,
}

pub fn forget(config: &Config, request: &Request) -> Result<Forgotten, Error> {
    let branch = request.branch;
    project::check_branch_name(branch)?;
    let store = Store::open()?;
    // Before looking for the Worktree, or the records of a new one could go.
    let state = project::load_quietly(config, &store)?;
    let project = find_project(config, &state, request)?;
    let mut forgotten = Forgotten {
        project: project::name(config, &project).to_owned(),
        project_path: project.clone(),
        branch: branch.to_owned(),
        has_worktree: false,
        tabs: Vec::new(),
        issue: None,
        closed_tabs: Vec::new(),
        warnings: Vec::new(),
    };
    let records = state.projects.get(&project);
    let Some(records) = records.and_then(|records| records.worktrees.get(branch)) else {
        return Ok(forgotten);
    };
    if Wt::find()?.list(&project)?.has_worktree(branch) {
        forgotten.has_worktree = true;
        return Ok(forgotten);
    }

    forgotten.tabs.clone_from(&records.tabs);
    if records.issue.is_some() && (request.unlink || !project::find_branch(&project, branch)?.here)
    {
        forgotten.issue.clone_from(&records.issue);
    }
    let mut closing = Vec::new();
    if request.close_tabs {
        match tabs::read(&records.tabs) {
            Ok(open) => {
                for tab in open.unwrap_or_default() {
                    match tabs::why_it_stays(&tab, None) {
                        Some(why) => forgotten.warnings.push(why),
                        None => closing.push(tab.id),
                    }
                }
            }
            Err(reason) => {
                let tabs = records.tabs.join(", ");
                forgotten
                    .warnings
                    .push(format!("can't close {tabs}: {reason}"));
            }
        }
    }
    // First, because closing a Tab can end moira too.
    let stale = Stale {
        project,
        branch: branch.to_owned(),
        issue: forgotten.issue.clone(),
        tabs: forgotten.tabs.clone(),
    };
    reconcile::forget(&store, &[stale])?;
    let ids: Vec<&str> = closing.iter().map(String::as_str).collect();
    let problems = tabs::close(&ids);
    if problems.is_empty() {
        forgotten.closed_tabs = closing;
    }
    forgotten.warnings.extend(problems);
    Ok(forgotten)
}

/// The path of the Project. The hook runs for every repo, so one that isn't a Project is
/// fine: there is nothing to forget.
fn find_project(config: &Config, state: &State, request: &Request) -> Result<String, Error> {
    project::find_for(config, state, request.project, request.branch).or_else(|error| {
        let repo = request
            .project
            .and_then(|path| project::main_worktree(Path::new(path)).ok()?);
        repo.ok_or(error)
    })
}

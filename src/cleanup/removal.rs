//! Removing what a plan says, one Worktree at a time, after another look at each.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::cache;
use crate::cleanup::rules::{self, BranchOutcome, BranchPlan, Decision, InUse, Reason, ReasonKind};
use crate::cleanup::{Checked, Entry, Outcome, Plan, ProjectHooks};
use crate::error::Error;
use crate::project;
use crate::reconcile::{self, Stale};
use crate::rex::OpenTab;
use crate::state::{Store, WorktreeRecords};
use crate::tabs;
use crate::wt::{self, BranchFate, DeleteBranch, HOOKS_OF_REMOVE, Hook, Hooks, Remove, Removed};

/// What to do with the worktrunk hooks of a Project.
#[derive(Clone)]
pub enum HookChoice {
    /// Run them all, or skip them all, or only run approved ones.
    Use(Hooks),
    /// Run these, which the user saw, and the approved ones.
    Run(Vec<Hook>),
    /// Its Worktrees are kept, for this reason.
    Keep(Reason),
}

impl HookChoice {
    /// Nobody said that the hooks can run.
    pub fn keep_unapproved() -> Self {
        Self::keep("its Project has hooks nobody approved")
    }

    pub fn keep_unreadable(error: &Error) -> Self {
        let reason = &error.message;
        Self::keep(&format!("can't read the hooks of its Project ({reason})"))
    }

    fn keep(problem: &str) -> Self {
        let message = format!(
            "{problem}: use --approve-hooks to run them this time, or --no-hooks to skip every hook"
        );
        Self::Keep(Reason::new(ReasonKind::HooksNeedApproval, message))
    }
}

/// A Worktree that can be removed right now.
struct Ready<'a> {
    branch: BranchPlan,
    hooks: Hooks,
    records: WorktreeRecords,
    project: &'a str,
}

impl Plan {
    /// The paths of the Projects with Worktrees to remove.
    pub fn projects_to_change(&self) -> BTreeSet<String> {
        let entries = self.report.worktrees.iter();
        entries
            .filter(|entry| entry.outcome == Outcome::WouldRemove)
            .map(|entry| entry.project_path.clone())
            .collect()
    }

    /// The hooks of the Project at this path that a removal would run and nobody approved.
    fn unapproved_hooks(&self, project: &str) -> Result<Vec<Hook>, Error> {
        self.wt
            .unapproved_hooks(Path::new(project), HOOKS_OF_REMOVE)
    }

    /// What somebody has to decide about before a removal in the Project at this path. None
    /// if every hook is approved.
    pub fn hooks_to_ask_about(&self, project: &str) -> Option<ProjectHooks> {
        let (hooks, error) = match self.unapproved_hooks(project) {
            Ok(hooks) if hooks.is_empty() => return None,
            Ok(hooks) => (hooks, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let mut entries = self.report.worktrees.iter();
        let entry = entries.find(|entry| entry.project_path == project);
        Some(ProjectHooks {
            project: entry.map_or(project, |entry| &entry.project).to_owned(),
            project_path: project.to_owned(),
            hooks,
            error,
        })
    }

    /// Puts the hooks nobody approved into the report, for whoever asks about them.
    pub fn report_hooks(&mut self) {
        let projects = self.projects_to_change();
        let hooks = projects
            .iter()
            .filter_map(|project| self.hooks_to_ask_about(project));
        self.report.hooks = hooks.collect();
    }

    /// Keeps the Worktrees of the Projects for which nobody decided about the hooks.
    pub fn keep_without_hooks(&mut self, choices: &BTreeMap<String, HookChoice>) {
        for entry in &mut self.report.worktrees {
            let choice = choices.get(&entry.project_path);
            if let (Outcome::WouldRemove, Some(HookChoice::Keep(reason))) = (entry.outcome, choice)
            {
                entry.keep(reason.clone());
            }
        }
    }

    /// Removes the Worktrees, and calls `done` after each.
    pub fn remove(&mut self, choices: &BTreeMap<String, HookChoice>, mut done: impl FnMut(&Entry)) {
        // They come out of the plan, so that it can be read meanwhile.
        let mut entries = std::mem::take(&mut self.report.worktrees);
        for entry in &mut entries {
            if entry.outcome != Outcome::WouldRemove {
                continue;
            }
            let project = entry.project_path.clone();
            match self.check_again(entry, &project, choices.get(&project)) {
                Ok(ready) => self.remove_one(entry, ready),
                Err(reason) => entry.keep(reason),
            }
            done(entry);
        }
        self.report.worktrees = entries;
    }

    /// Looks again at everything that could have changed here, but not at the PR and the
    /// Issue. Returns why the Worktree has to stay if something did. The entry gets the
    /// Tabs and programs there are now.
    fn check_again<'a>(
        &self,
        entry: &mut Entry,
        project: &'a str,
        choice: Option<&HookChoice>,
    ) -> Result<Ready<'a>, Reason> {
        let hooks = self.hooks_to_run(project, choice)?;
        let unknown = |error: Error| {
            let message = format!("couldn't check it again: {}", error.message);
            Reason::new(ReasonKind::GitStateUnknown, message)
        };
        let worktrees = self.wt.worktrees(project).map_err(unknown)?;
        let worktree = worktrees
            .into_iter()
            .find(|found| found.branch.as_ref() == Some(&entry.branch) && found.path == entry.path)
            .ok_or_else(|| Reason::new(ReasonKind::WorktreeMissing, "it isn't there any more"))?;
        if worktree.head != entry.head {
            return Err(Reason::head_moved());
        }

        let state = Store::open()
            .and_then(|store| store.read())
            .map_err(|error| Reason::tabs_unknown(&error.message))?;
        let records = state.projects.get(project);
        let records = records.and_then(|records| records.worktrees.get(&entry.branch));
        let records = records.cloned().unwrap_or_default();
        entry.tabs.clone_from(&records.tabs);
        let open = tabs::read(&records.tabs).map_err(|reason| Reason::tabs_unknown(&reason))?;
        let seen: Vec<&OpenTab> = open.iter().flatten().collect();
        entry.programs = tabs::list_programs(&entry.path, &seen);
        let in_use: InUse = self.myself.find_use(&entry.path, Ok(&seen));

        // It was finished, so what counts is whether something would be lost.
        let known = &self.known[project];
        let facts = known.facts(&entry.branch, &worktree, in_use);
        let branch = match rules::decide(&facts, true) {
            Some(Decision::Remove { branch, .. }) => branch,
            Some(Decision::Keep(reason)) => return Err(reason),
            None => unreachable!("there is a decision about every named one"),
        };
        // Once more, because Rex can take a while and `-D` deletes any commit.
        if project::last_commit(project, &entry.branch).map_err(unknown)? != entry.head {
            return Err(Reason::head_moved());
        }
        Ok(Ready {
            // The user was told that the branch stays.
            branch: match entry.branch_plan {
                Some(BranchPlan::Keep) => BranchPlan::Keep,
                _ => branch,
            },
            hooks,
            records,
            project,
        })
    }

    fn hooks_to_run(&self, project: &str, choice: Option<&HookChoice>) -> Result<Hooks, Reason> {
        let need_approval = |message: String| Reason::new(ReasonKind::HooksNeedApproval, message);
        match choice {
            Some(HookChoice::Use(hooks)) => Ok(*hooks),
            Some(HookChoice::Keep(reason)) => Err(reason.clone()),
            Some(HookChoice::Run(seen)) => {
                let now = self
                    .unapproved_hooks(project)
                    .map_err(|error| need_approval(error.message))?;
                if now.iter().all(|hook| seen.contains(hook)) {
                    return Ok(Hooks::All);
                }
                Err(need_approval(
                    "its Project has other hooks by now, which nobody approved".to_owned(),
                ))
            }
            // Without a choice, `wt` refuses to run what isn't approved.
            None => Ok(Hooks::Approved),
        }
    }

    fn remove_one(&self, entry: &mut Entry, ready: Ready) {
        let request = Remove {
            branch: &entry.branch,
            delete_branch: match ready.branch {
                BranchPlan::Delete | BranchPlan::LeaveToWt => DeleteBranch::IfMerged,
                BranchPlan::ForceDelete => DeleteBranch::Always,
                BranchPlan::Keep => DeleteBranch::Never,
            },
            hooks: ready.hooks,
        };
        let removed = self
            .wt
            .remove(ready.project, &request)
            .or_else(|error| self.recover(entry, ready.project, error));
        let Removed { branch, failure } = match removed {
            Ok(removed) => removed,
            Err(error) => {
                entry.outcome = Outcome::Failed;
                entry.branch_outcome = None;
                entry.reason = Reason::new(ReasonKind::RemoveFailed, error.message);
                return;
            }
        };

        entry.outcome = Outcome::Removed;
        let mut warnings: Vec<String> = failure.map(|error| error.message).into_iter().collect();
        entry.branch_outcome = match branch {
            BranchFate::Deleted => Some(BranchOutcome::Deleted),
            BranchFate::Kept(why) => {
                if ready.branch.expected() == Some(BranchOutcome::Deleted) {
                    warnings.push(format!("`wt` didn't delete the branch: {why}"));
                }
                Some(BranchOutcome::Kept)
            }
            BranchFate::Unknown => None,
        };
        cache::drop_worktree(ready.project, &entry.branch);
        warnings.extend(self.close_and_forget(entry, ready));
        for warning in &warnings {
            eprintln!("warning: {}: {}: {warning}", entry.project, entry.branch);
        }
        entry.warnings.extend(warnings);
    }

    /// Looks whether the Worktree is gone all the same after `wt remove` failed.
    fn recover(&self, entry: &Entry, project: &str, error: Error) -> Result<Removed, Error> {
        let is_gone = self.wt.worktrees(project).is_ok_and(|worktrees| {
            let mut paths = worktrees.iter().map(|worktree| &worktree.path);
            !paths.any(|path| *path == entry.path)
        });
        if !is_gone {
            return Err(error);
        }
        let branch = match project::find_branch(project, &entry.branch) {
            Ok(found) if found.here => BranchFate::Kept("it is still there".to_owned()),
            Ok(_) => BranchFate::Deleted,
            Err(_) => BranchFate::Unknown,
        };
        Ok(Removed {
            branch,
            failure: Some(error),
        })
    }

    /// Closes the Tabs of a removed Worktree and forgets its records. A `post-remove` hook
    /// can do the same at the same time. Returns what went wrong.
    fn close_and_forget(&self, entry: &mut Entry, ready: Ready) -> Vec<String> {
        let recorded = ready.records.tabs;
        // Looks again, because a hook can take long, and a pane can be elsewhere by now.
        let found = tabs::find_to_close(&recorded, Some(Path::new(&entry.path)));
        let closed = tabs::close(&found.tabs);
        // If none is open, the hook closed them, with the programs seen before.
        if !found.tabs.is_empty() || !found.warnings.is_empty() {
            let mut tabs = found.tabs;
            tabs.retain(|tab| closed.tabs.contains(&tab.id));
            entry.programs = tabs::list_programs(&entry.path, &tabs.iter().collect::<Vec<_>>());
        }
        let mut warnings = found.warnings;
        warnings.extend(closed.warnings);

        let is_deleted = entry.branch_outcome == Some(BranchOutcome::Deleted);
        let stale = Stale {
            project: ready.project.to_owned(),
            branch: entry.branch.clone(),
            // Closing takes long enough for someone to make the Worktree again.
            issue: ready.records.issue.filter(|_| {
                let is_gone = |all: Vec<_>| !wt::has_worktree(ready.project, &all, &entry.branch);
                is_deleted && self.wt.worktrees(ready.project).is_ok_and(is_gone)
            }),
            // Without Rex, nobody knows whether they are closed. `moira list` forgets them.
            tabs: if found.is_rex_stopped || closed.is_rex_stopped {
                Vec::new()
            } else {
                recorded
            },
        };
        if stale.issue.is_some() || !stale.tabs.is_empty() {
            let forgotten = Store::open().and_then(|store| reconcile::forget(&store, &[stale]));
            warnings.extend(forgotten.err().map(|error| error.message));
        }
        warnings
    }
}

impl Entry {
    /// Leaves only what the user was told before.
    pub(super) fn keep_to(&mut self, checked: &Checked) {
        if self.head != checked.head {
            self.keep(Reason::head_moved());
        } else if checked.keeps_branch && self.outcome == Outcome::WouldRemove {
            self.branch_plan = Some(BranchPlan::Keep);
            self.branch_outcome = BranchPlan::Keep.expected();
        }
    }

    fn keep(&mut self, reason: Reason) {
        self.outcome = Outcome::Kept;
        self.reason = reason;
        self.branch_outcome = None;
        self.programs.clear();
    }
}

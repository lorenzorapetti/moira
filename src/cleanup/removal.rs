//! Removing what a plan says, one Worktree at a time, after another look at each.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::cleanup::rules::{self, BranchOutcome, BranchPlan, Decision, InUse, Reason, ReasonKind};
use crate::cleanup::{Entry, Outcome, Plan, list_programs};
use crate::error::Error;
use crate::project;
use crate::reconcile::{self, Stale};
use crate::rex::OpenTab;
use crate::state::{Store, WorktreeRecords};
use crate::tabs;
use crate::wt::{DeleteBranch, HOOKS_OF_REMOVE, Hook, Hooks, Remove, Removed};

/// What to do with the worktrunk hooks of a Project.
pub enum HookChoice {
    /// Run them all, or skip them all, or only run approved ones.
    Use(Hooks),
    /// Run these, which the user saw, and the approved ones.
    Run(Vec<Hook>),
    /// Nobody said that they can run, so its Worktrees are kept.
    Keep,
}

/// A Worktree that can be removed right now.
struct Ready<'a> {
    branch: BranchPlan,
    hooks: Hooks,
    records: WorktreeRecords,
    /// None if Rex isn't running.
    open: Option<Vec<OpenTab>>,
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
    pub fn unapproved_hooks(&self, project: &str) -> Result<Vec<Hook>, Error> {
        self.wt
            .unapproved_hooks(Path::new(project), HOOKS_OF_REMOVE)
    }

    /// Keeps the Worktrees of the Projects for which nobody decided about the hooks.
    pub fn keep_without_hooks(&mut self, choices: &BTreeMap<String, HookChoice>) {
        for entry in &mut self.report.worktrees {
            let choice = choices.get(&entry.project_path);
            if entry.outcome == Outcome::WouldRemove && matches!(choice, Some(HookChoice::Keep)) {
                let message = "its Project has hooks nobody approved: use --approve-hooks to run \
                               them this time, or --no-hooks to skip every hook";
                entry.keep(Reason::new(ReasonKind::HooksNeedApproval, message));
            }
        }
    }

    /// Removes the Worktrees, and calls `done` after each.
    pub fn remove(&mut self, choices: &BTreeMap<String, HookChoice>, mut done: impl FnMut(&Entry)) {
        self.keep_without_hooks(choices);
        // They come out of the plan, so that it can be read meanwhile.
        let mut entries = std::mem::take(&mut self.report.worktrees);
        for entry in &mut entries {
            if entry.outcome != Outcome::WouldRemove {
                continue;
            }
            let project = entry.project_path.clone();
            match self.check(entry, &project, choices.get(&project)) {
                Ok(ready) => self.remove_one(entry, ready),
                Err(reason) => entry.keep(reason),
            }
            done(entry);
        }
        self.report.worktrees = entries;
    }

    /// Looks again at everything that could have changed here, but not at the PR and the
    /// Issue. Returns why the Worktree has to stay if something did.
    fn check<'a>(
        &self,
        entry: &mut Entry,
        project: &'a str,
        choice: Option<&HookChoice>,
    ) -> Result<Ready<'a>, Reason> {
        let hooks = self.choose_hooks(project, choice)?;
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
            let message = "its last commit changed since moira checked it";
            return Err(Reason::new(ReasonKind::HeadMoved, message));
        }

        // Last, because it changes the fastest.
        let cant_check_tabs = |reason: String| {
            let message = format!("couldn't check its Tabs: {reason}");
            Reason::new(ReasonKind::TabsUnknown, message)
        };
        let state = Store::open()
            .and_then(|store| store.read())
            .map_err(|error| cant_check_tabs(error.message))?;
        let records = state.projects.get(project);
        let records = records.and_then(|records| records.worktrees.get(&entry.branch));
        let records = records.cloned().unwrap_or_default();
        entry.tabs.clone_from(&records.tabs);
        let open = tabs::read(&records.tabs).map_err(cant_check_tabs)?;
        let seen: Vec<&OpenTab> = open.iter().flatten().collect();
        entry.programs = list_programs(&entry.path, &seen);
        let in_use: InUse = self.myself.find_use(&entry.path, Ok(&seen));

        // It was finished, so what counts is whether something would be lost.
        let known = &self.known[project];
        let facts = known.facts(&entry.branch, &worktree, in_use);
        let branch = match rules::decide(&facts, true) {
            Some(Decision::Remove { branch, .. }) => branch,
            Some(Decision::Keep(reason)) => return Err(reason),
            None => unreachable!("there is a decision about every named one"),
        };
        Ok(Ready {
            // The user was told that the branch stays.
            branch: match entry.branch_plan {
                Some(BranchPlan::Keep) => BranchPlan::Keep,
                _ => branch,
            },
            hooks,
            records,
            open,
            project,
        })
    }

    fn choose_hooks(&self, project: &str, choice: Option<&HookChoice>) -> Result<Hooks, Reason> {
        let need_approval = |message: String| Reason::new(ReasonKind::HooksNeedApproval, message);
        match choice {
            Some(HookChoice::Use(hooks)) => Ok(*hooks),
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
            Some(HookChoice::Keep) | None => Ok(Hooks::Approved),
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
        let Removed {
            branch_outcome,
            failure,
        } = match removed {
            Ok(removed) => removed,
            Err(error) => {
                entry.outcome = Outcome::Failed;
                entry.branch_outcome = None;
                entry.reason = Reason::new(ReasonKind::RemoveFailed, error.message);
                return;
            }
        };

        let is_deleted = branch_outcome == "deleted";
        entry.outcome = Outcome::Removed;
        entry.branch_outcome = Some(if is_deleted {
            BranchOutcome::Deleted
        } else {
            BranchOutcome::Kept
        });
        let mut warnings: Vec<String> = failure.map(|error| error.message).into_iter().collect();
        if !is_deleted && ready.branch.expected() == Some(BranchOutcome::Deleted) {
            warnings.push(format!("`wt` didn't delete the branch: {branch_outcome}"));
        }
        warnings.extend(self.leave(entry, ready, is_deleted));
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
        let branch = project::find_branch(project, &entry.branch);
        let branch_outcome = match branch {
            Ok(found) if !found.here => "deleted",
            _ => "unknown",
        };
        Ok(Removed {
            branch_outcome: branch_outcome.to_owned(),
            failure: Some(error),
        })
    }

    /// Closes the Tabs of a removed Worktree and forgets its records. A `post-remove` hook
    /// can do the same at the same time. Returns what went wrong.
    fn leave(&self, entry: &Entry, ready: Ready, is_deleted: bool) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut closing = Vec::new();
        for tab in ready.open.iter().flatten() {
            match tabs::why_it_stays(tab, Some(Path::new(&entry.path))) {
                Some(why) => warnings.push(why),
                None => closing.push(tab.id.as_str()),
            }
        }
        warnings.extend(tabs::close(&closing));
        let stale = Stale {
            project: ready.project.to_owned(),
            branch: entry.branch.clone(),
            issue: ready.records.issue.filter(|_| is_deleted),
            // Without Rex, nobody knows whether they are closed. `moira list` forgets them.
            tabs: match ready.open {
                Some(_) => ready.records.tabs,
                None => Vec::new(),
            },
        };
        let is_nothing = stale.issue.is_none() && stale.tabs.is_empty();
        let forgotten = if is_nothing {
            Ok(())
        } else {
            Store::open().and_then(|store| reconcile::forget(&store, &[stale]))
        };
        warnings.extend(forgotten.err().map(|error| error.message));
        warnings
    }
}

impl Entry {
    fn keep(&mut self, reason: Reason) {
        self.outcome = Outcome::Kept;
        self.reason = reason;
        self.branch_outcome = None;
        self.programs.clear();
    }
}

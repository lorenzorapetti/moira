//! Forgetting the records of Worktrees and branches that are gone (ADR 0001).

use crate::error::Error;
use crate::state::{Project, Store};
use crate::wt::{Listing, Wt};

/// The records of a branch to forget, as they were when moira looked.
pub struct Stale {
    /// The Project's path.
    pub project: String,
    pub branch: String,
    /// The key in its Issue Link, if that goes too.
    pub issue: Option<String>,
    pub tabs: Vec<String>,
}

/// Finds what to forget of the Project at this path: the Tabs of Worktrees that
/// are gone and the Issue Links of branches that are gone. `records` must be from
/// before the `listing`, and that must be live, or a new Worktree looks gone.
pub fn find_stale(wt: &Wt, path: &str, records: &Project, listing: &Listing) -> Vec<Stale> {
    let gone = || {
        let records = records.worktrees.iter();
        records.filter(|(branch, _)| !listing.has_worktree(branch))
    };
    // A link outlives its Worktree, so only then the branches matter. If they
    // can't be read, the links stay until the next time.
    let branches = gone()
        .any(|(_, records)| records.issue.is_some())
        .then(|| wt.branches(path).ok())
        .flatten();
    gone()
        .map(|(branch, records)| Stale {
            project: path.to_owned(),
            branch: branch.clone(),
            issue: records
                .issue
                .clone()
                .filter(|_| branches.as_ref().is_some_and(|all| !all.contains(branch))),
            tabs: records.tabs.clone(),
        })
        .filter(|stale| stale.issue.is_some() || !stale.tabs.is_empty())
        .collect()
}

/// Forgets these records, but not what other processes recorded since.
pub fn forget(store: &Store, stale: &[Stale]) -> Result<(), Error> {
    if stale.is_empty() {
        return Ok(());
    }
    store.update(|state| {
        for stale in stale {
            let Some(project) = state.projects.get_mut(&stale.project) else {
                continue;
            };
            project.change_records(&stale.branch, |records| {
                records.tabs.retain(|tab| !stale.tabs.contains(tab));
                if stale.issue.is_some() && records.issue == stale.issue {
                    records.issue = None;
                }
            });
        }
    })?;
    Ok(())
}

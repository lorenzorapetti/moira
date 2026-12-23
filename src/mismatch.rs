//! When a Worktree's PR, Issue and commits disagree about whether its work is over.
//! moira shows it and never fixes it.

use std::fmt::{self, Display, Formatter};

use crate::config::StateKind;
use crate::forge::PrState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mismatch {
    MergedButIssueOpen,
    ClosedButIssueOpen,
    IssueOverButPrOpen,
    IssueDoneButUnmerged,
}

/// What is known about the PR of a Worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownPr {
    Is(PrState),
    /// There is none.
    Missing,
    /// It wasn't fetched, or the Forge couldn't be read.
    Unknown,
}

/// Finds what disagrees. `issue` is the kind of the Issue in the *stored* link: a guess
/// can be wrong, so it never counts. `has_unmerged_commits` is about the default branch.
pub fn find(issue: StateKind, pr: KnownPr, has_unmerged_commits: bool) -> Option<Mismatch> {
    let is_over = matches!(issue, StateKind::Done | StateKind::Cancelled);
    match pr {
        KnownPr::Is(PrState::Merged) if !is_over => Some(Mismatch::MergedButIssueOpen),
        KnownPr::Is(PrState::Closed) if !is_over => Some(Mismatch::ClosedButIssueOpen),
        KnownPr::Is(PrState::Open) if is_over => Some(Mismatch::IssueOverButPrOpen),
        // Cancelled work is never merged.
        KnownPr::Missing if issue == StateKind::Done && has_unmerged_commits => {
            Some(Mismatch::IssueDoneButUnmerged)
        }
        _ => None,
    }
}

impl Display for Mismatch {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::MergedButIssueOpen => "The PR was merged, but the Issue isn't done",
            Self::ClosedButIssueOpen => {
                "The PR was closed without merging, but the Issue isn't done or cancelled"
            }
            Self::IssueOverButPrOpen => "The Issue is done or cancelled, but the PR is still open",
            Self::IssueDoneButUnmerged => {
                "The Issue is done, but there are commits outside the default branch and no PR"
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use StateKind::{Cancelled, Done, Open, Started};

    const KINDS: [StateKind; 4] = [Open, Started, Done, Cancelled];

    /// The kinds of Issue that disagree with this PR, and how.
    fn found(pr: KnownPr, has_unmerged_commits: bool) -> Vec<(StateKind, Mismatch)> {
        let find = |kind| Some((kind, find(kind, pr, has_unmerged_commits)?));
        KINDS.into_iter().filter_map(find).collect()
    }

    #[test]
    fn a_merged_pr_with_an_issue_that_is_open_or_started() {
        let mismatch = Mismatch::MergedButIssueOpen;
        for has_unmerged_commits in [false, true] {
            assert_eq!(
                found(KnownPr::Is(PrState::Merged), has_unmerged_commits),
                [(Open, mismatch), (Started, mismatch)]
            );
        }
    }

    #[test]
    fn a_pr_closed_without_merging_with_an_issue_that_is_open_or_started() {
        let mismatch = Mismatch::ClosedButIssueOpen;
        for has_unmerged_commits in [false, true] {
            assert_eq!(
                found(KnownPr::Is(PrState::Closed), has_unmerged_commits),
                [(Open, mismatch), (Started, mismatch)]
            );
        }
    }

    #[test]
    fn an_issue_that_is_done_or_cancelled_with_an_open_pr() {
        let mismatch = Mismatch::IssueOverButPrOpen;
        for has_unmerged_commits in [false, true] {
            assert_eq!(
                found(KnownPr::Is(PrState::Open), has_unmerged_commits),
                [(Done, mismatch), (Cancelled, mismatch)]
            );
        }
    }

    #[test]
    fn a_done_issue_with_unmerged_commits_and_no_pr() {
        let mismatch = Mismatch::IssueDoneButUnmerged;
        assert_eq!(found(KnownPr::Missing, true), [(Done, mismatch)]);
        assert_eq!(found(KnownPr::Missing, false), []);
        // There can be a PR.
        assert_eq!(found(KnownPr::Unknown, true), []);
    }
}

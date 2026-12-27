//! The rules of cleanup: which Worktrees it suggests, and which it may remove. They only
//! look at facts others gathered.

use serde::Serialize;

use crate::config::StateKind;
use crate::forge::{PrState, PullRequest};
use crate::wt::{Checkout, Integration, IntegrationReason, Operation};

/// What is known about a worktree now. Nothing in it may be from an earlier refresh.
pub struct Facts<'a> {
    pub checkout: &'a Checkout,
    /// None if nobody can tell it.
    pub default_branch: Option<&'a str>,
    pub here: Here,
    pub pr: Pr<'a>,
    pub issue: LinkedIssue,
}

/// Whether moira itself runs in a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Here {
    No,
    Yes,
    /// Rex couldn't say whether moira's pane is in one of its Tabs, for this reason.
    Unknown(String),
}

/// The PR of the branch.
#[derive(Clone, Copy)]
pub enum Pr<'a> {
    Is(&'a PullRequest),
    Missing,
    /// The Forge couldn't be read.
    Unknown,
}

/// The Issue of the *stored* link. A guess can be wrong, so it never counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkedIssue {
    Is(StateKind),
    /// There is no stored link.
    Missing,
    /// The Tracker couldn't be read, or doesn't have it.
    Unknown,
}

/// Why a Worktree would be removed or is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Reason {
    pub kind: ReasonKind,
    /// In words for the user.
    pub message: String,
}

/// The kinds scripts can match on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonKind {
    // Why it would be removed.
    FolderGone,
    PrMerged,
    Integrated,
    IssueDone,
    IssueCancelled,
    PrClosed,
    /// The user named it, and nothing would be lost.
    SafeToRemove,
    // Why it is kept.
    MainWorktree,
    Detached,
    Locked,
    CheckedOutTwice,
    MoiraRunsHere,
    TabsUnknown,
    OperationInProgress,
    UncommittedChanges,
    UnmergedCommits,
    GitStateUnknown,
    PrUnknown,
    IssueUnknown,
}

impl Reason {
    fn new(kind: ReasonKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// What happens to the branch of a removed Worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchOutcome {
    Deleted,
    Kept,
}

/// What cleanup would do with a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Remove {
        reason: Reason,
        /// None if only `wt` can tell: it deletes the branch if that is merged.
        branch: Option<BranchOutcome>,
    },
    Keep(Reason),
}

/// Whether the work is over.
#[derive(Debug, PartialEq, Eq)]
enum Finished {
    Yes(Reason),
    No,
    /// It looks like it, but this couldn't be checked.
    Unsure(Reason),
}

/// Decides about a worktree. None if it isn't Finished, so that cleanup doesn't suggest
/// it. One the user named doesn't have to be.
pub fn decide(facts: &Facts, is_named: bool) -> Option<Decision> {
    let finished = facts.finished();
    // To moira, these two aren't Worktrees.
    let is_other = facts.checkout.is_main || facts.checkout.is_detached;
    if !is_named && (is_other || finished == Finished::No) {
        return None;
    }
    if let Some(reason) = facts.never_removed() {
        return Some(Decision::Keep(reason));
    }
    let reason = match finished {
        Finished::Yes(reason) => reason,
        Finished::Unsure(reason) if !is_named => return Some(Decision::Keep(reason)),
        Finished::Unsure(_) | Finished::No => {
            Reason::new(ReasonKind::SafeToRemove, "nothing would be lost")
        }
    };
    Some(match facts.safe_to_remove() {
        Ok(branch) => Decision::Remove { reason, branch },
        Err(reason) => Decision::Keep(reason),
    })
}

impl<'a> Facts<'a> {
    fn finished(&self) -> Finished {
        if matches!(self.pr, Pr::Is(pr) if pr.state == PrState::Open) {
            return Finished::No;
        }
        let Some(evidence) = self.evidence() else {
            return match self.over_pr() {
                Some((_, None)) => Finished::Unsure(cant_check_commits()),
                Some((pr, Some(true)))
                    if pr.state == PrState::Closed && self.issue == LinkedIssue::Unknown =>
                {
                    let message = format!(
                        "PR #{} was closed, but its Issue couldn't be checked",
                        pr.number
                    );
                    Finished::Unsure(Reason::new(ReasonKind::IssueUnknown, message))
                }
                _ => Finished::No,
            };
        };
        // There can be an open one.
        if matches!(self.pr, Pr::Unknown) {
            let message = format!("{}, but its PR couldn't be checked", evidence.message);
            return Finished::Unsure(Reason::new(ReasonKind::PrUnknown, message));
        }
        Finished::Yes(evidence)
    }

    /// What shows that the work is over, if there is no open PR.
    fn evidence(&self) -> Option<Reason> {
        let checkout = self.checkout;
        if checkout.is_gone {
            return Some(Reason::new(ReasonKind::FolderGone, "its folder is gone"));
        }
        if let Some(pr) = self.merged_pr() {
            let message = format!("PR #{} was merged into {}", pr.number, pr.base);
            return Some(Reason::new(ReasonKind::PrMerged, message));
        }
        // A new Worktree has the other reasons too.
        if let Integration::By(
            IntegrationReason::TreesMatch
            | IntegrationReason::MergeAddsNothing
            | IntegrationReason::PatchIdMatch,
        ) = checkout.integration
        {
            let message = format!("its changes are in {}", self.default_name());
            return Some(Reason::new(ReasonKind::Integrated, message));
        }
        match self.issue {
            LinkedIssue::Is(StateKind::Done) => {
                return Some(Reason::new(ReasonKind::IssueDone, "its Issue is done"));
            }
            LinkedIssue::Is(StateKind::Cancelled) => {
                let message = "its Issue is cancelled";
                return Some(Reason::new(ReasonKind::IssueCancelled, message));
            }
            _ => {}
        }
        let pr = self.abandoned_pr()?;
        let message = format!("PR #{} was closed without merging", pr.number);
        Some(Reason::new(ReasonKind::PrClosed, message))
    }

    /// Why it can't be removed whatever its state is, not even if the user named it.
    fn never_removed(&self) -> Option<Reason> {
        let checkout = self.checkout;
        let (kind, message) = if checkout.is_main {
            (ReasonKind::MainWorktree, "it is the main worktree")
        } else if checkout.is_detached {
            (ReasonKind::Detached, "it is on no branch now")
        } else if checkout.is_locked {
            (ReasonKind::Locked, "it is locked")
        } else if checkout.is_duplicate {
            let message = "its branch is checked out in two worktrees";
            (ReasonKind::CheckedOutTwice, message)
        } else {
            return match &self.here {
                Here::No => None,
                Here::Yes => Some(Reason::new(
                    ReasonKind::MoiraRunsHere,
                    "moira is running here",
                )),
                Here::Unknown(reason) => Some(Reason::new(
                    ReasonKind::TabsUnknown,
                    format!("couldn't check its Tabs: {reason}"),
                )),
            };
        };
        Some(Reason::new(kind, message))
    }

    /// What happens to the branch if removing the Worktree loses nothing, or else why it
    /// would.
    fn safe_to_remove(&self) -> Result<Option<BranchOutcome>, Reason> {
        let checkout = self.checkout;
        let is_abandoned = self.is_abandoned();
        if checkout.is_gone {
            // No files are left to lose, and nothing is known about its commits.
            return Ok(if self.is_merged_head() {
                Some(BranchOutcome::Deleted)
            } else {
                is_abandoned.then_some(BranchOutcome::Kept)
            });
        }
        match &checkout.operation {
            Operation::None => {}
            Operation::Unknown => return Err(cant_check_files()),
            Operation::Is(name) => {
                let message = format!("a {name} is in progress");
                return Err(Reason::new(ReasonKind::OperationInProgress, message));
            }
        }
        match checkout.has_changes {
            Some(false) => {}
            Some(true) => {
                let message = "it has uncommitted changes";
                return Err(Reason::new(ReasonKind::UncommittedChanges, message));
            }
            None => return Err(cant_check_files()),
        }
        if self.is_merged_head() {
            return Ok(Some(BranchOutcome::Deleted));
        }
        match checkout.integration {
            Integration::By(_) => Ok(Some(BranchOutcome::Deleted)),
            Integration::Unknown => Err(cant_check_commits()),
            Integration::None if is_abandoned => Ok(Some(BranchOutcome::Kept)),
            Integration::None => Err(self.uncovered()),
        }
    }

    /// Says which commits would be lost.
    fn uncovered(&self) -> Reason {
        let commits = match self.checkout.ahead {
            Some(1) => "1 commit".to_owned(),
            Some(ahead) => format!("{ahead} commits"),
            // Such as a branch without a common commit.
            None => "commits".to_owned(),
        };
        let mut message = format!("{commits} not in {}", self.default_name());
        if let Some(pr) = self.merged_pr() {
            message += &format!(", and merged PR #{} ends at another commit", pr.number);
        } else if matches!(self.pr, Pr::Unknown) {
            message += ", and its PR couldn't be checked";
        }
        Reason::new(ReasonKind::UnmergedCommits, message)
    }

    /// Its merged or closed PR, and whether that counts. It can also be from an earlier
    /// branch of the same name, which shows in a Worktree without commits of its own. None
    /// if moira can't tell.
    fn over_pr(&self) -> Option<(&'a PullRequest, Option<bool>)> {
        let Pr::Is(pr) = self.pr else {
            return None;
        };
        let checkout = self.checkout;
        let counts = match (checkout.ahead, checkout.integration) {
            _ if pr.state == PrState::Open => return None,
            _ if self.is_head(pr) => Some(true),
            (Some(ahead), _) => Some(ahead > 0),
            (None, Integration::None) => Some(true),
            (None, _) => None,
        };
        Some((pr, counts))
    }

    /// Its PR, if that counts and was merged into the default branch.
    fn merged_pr(&self) -> Option<&'a PullRequest> {
        let (pr, counts) = self.over_pr()?;
        let is_merged =
            pr.state == PrState::Merged && Some(pr.base.as_str()) == self.default_branch;
        (is_merged && counts == Some(true)).then_some(pr)
    }

    /// Its PR, if that counts and was closed without merging, and the Issue doesn't say
    /// that the work goes on.
    fn abandoned_pr(&self) -> Option<&'a PullRequest> {
        let (pr, counts) = self.over_pr()?;
        let goes_on = match self.issue {
            LinkedIssue::Is(kind) => !kind.is_done_or_cancelled(),
            LinkedIssue::Missing => false,
            LinkedIssue::Unknown => true,
        };
        (pr.state == PrState::Closed && counts == Some(true) && !goes_on).then_some(pr)
    }

    fn is_abandoned(&self) -> bool {
        self.abandoned_pr().is_some() || self.issue == LinkedIssue::Is(StateKind::Cancelled)
    }

    /// Whether everything here was in a PR that was merged into the default branch.
    fn is_merged_head(&self) -> bool {
        self.merged_pr().is_some_and(|pr| self.is_head(pr))
    }

    /// Whether the Worktree is exactly at the last commit of this PR.
    fn is_head(&self, pr: &PullRequest) -> bool {
        self.checkout.head.as_deref() == Some(&pr.head_commit)
    }

    fn default_name(&self) -> &'a str {
        self.default_branch.unwrap_or("the default branch")
    }
}

fn cant_check_files() -> Reason {
    let message = "couldn't check it for uncommitted changes";
    Reason::new(ReasonKind::GitStateUnknown, message)
}

fn cant_check_commits() -> Reason {
    let message = "couldn't compare it with the default branch";
    Reason::new(ReasonKind::GitStateUnknown, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::Mergeability;
    use IntegrationReason::{
        Ancestor, MergeAddsNothing, NoAddedChanges, PatchIdMatch, SameCommit, TreesMatch,
    };

    const HEAD: &str = "1111";
    const ALL_REASONS: [IntegrationReason; 6] = [
        SameCommit,
        Ancestor,
        NoAddedChanges,
        TreesMatch,
        MergeAddsNothing,
        PatchIdMatch,
    ];

    /// A clean worktree with two commits that aren't in the default branch.
    fn checkout() -> Checkout {
        Checkout {
            branch: Some("feature".to_owned()),
            path: "/feature".to_owned(),
            head: Some(HEAD.to_owned()),
            is_main: false,
            is_detached: false,
            is_locked: false,
            is_duplicate: false,
            is_gone: false,
            has_changes: Some(false),
            operation: Operation::None,
            ahead: Some(2),
            integration: Integration::None,
        }
    }

    /// A clean worktree whose commits are in the default branch.
    fn integrated(reason: IntegrationReason) -> Checkout {
        let ahead = match reason {
            SameCommit | Ancestor => 0,
            _ => 2,
        };
        Checkout {
            ahead: Some(ahead),
            integration: Integration::By(reason),
            ..checkout()
        }
    }

    /// As `wt` says it of a worktree whose folder is gone.
    fn gone() -> Checkout {
        Checkout {
            is_gone: true,
            has_changes: None,
            operation: Operation::Unknown,
            ahead: None,
            integration: Integration::Unknown,
            ..checkout()
        }
    }

    /// PR #7 into `main`, with this last commit.
    fn pr(state: PrState, head: &str) -> PullRequest {
        PullRequest {
            number: 7,
            title: "Feature".to_owned(),
            url: "https://example.com/7".to_owned(),
            state,
            draft: false,
            base: "main".to_owned(),
            head_commit: head.to_owned(),
            reviews: None,
            mergeability: Mergeability::Unknown,
            checks: None,
        }
    }

    fn facts<'a>(checkout: &'a Checkout, pr: Pr<'a>, issue: LinkedIssue) -> Facts<'a> {
        Facts {
            checkout,
            default_branch: Some("main"),
            here: Here::No,
            pr,
            issue,
        }
    }

    /// The kind of the reason and the branch if it would be removed, or else only the
    /// kind of the reason to keep it.
    type Short = Option<Result<(ReasonKind, Option<BranchOutcome>), ReasonKind>>;

    fn shorten(decision: Option<Decision>) -> Short {
        Some(match decision? {
            Decision::Remove { reason, branch } => Ok((reason.kind, branch)),
            Decision::Keep(reason) => Err(reason.kind),
        })
    }

    fn suggested(checkout: &Checkout, pr: Pr, issue: LinkedIssue) -> Short {
        shorten(decide(&facts(checkout, pr, issue), false))
    }

    fn named(checkout: &Checkout, pr: Pr, issue: LinkedIssue) -> Short {
        shorten(decide(&facts(checkout, pr, issue), true))
    }

    fn removed(kind: ReasonKind, branch: BranchOutcome) -> Short {
        Some(Ok((kind, Some(branch))))
    }

    fn kept(kind: ReasonKind) -> Short {
        Some(Err(kind))
    }

    use BranchOutcome::{Deleted, Kept};
    use LinkedIssue::{Is, Missing};
    use StateKind::{Cancelled, Done, Open, Started};

    #[test]
    fn work_whose_changes_are_in_the_default_branch_is_finished() {
        for reason in [TreesMatch, MergeAddsNothing, PatchIdMatch] {
            let found = suggested(&integrated(reason), Pr::Missing, Missing);
            assert_eq!(found, removed(ReasonKind::Integrated, Deleted));
        }
    }

    #[test]
    fn a_new_worktree_is_not_suggested() {
        for reason in [SameCommit, Ancestor, NoAddedChanges] {
            let new = integrated(reason);
            assert_eq!(suggested(&new, Pr::Missing, Missing), None);
            assert_eq!(suggested(&new, Pr::Unknown, LinkedIssue::Unknown), None);
            assert_eq!(suggested(&new, Pr::Missing, Is(Started)), None);
            // It is with a finished Issue or PR.
            assert_eq!(
                suggested(&new, Pr::Missing, Is(Done)),
                removed(ReasonKind::IssueDone, Deleted)
            );
            let merged = pr(PrState::Merged, HEAD);
            assert_eq!(
                suggested(&new, Pr::Is(&merged), Missing),
                removed(ReasonKind::PrMerged, Deleted)
            );
        }
    }

    #[test]
    fn unfinished_work_is_not_suggested() {
        for issue in [Missing, Is(Open), Is(Started), LinkedIssue::Unknown] {
            assert_eq!(suggested(&checkout(), Pr::Missing, issue), None);
        }
        assert_eq!(suggested(&checkout(), Pr::Unknown, Missing), None);
    }

    #[test]
    fn a_merged_pr_finishes_the_work_only_in_the_default_branch() {
        let merged = pr(PrState::Merged, HEAD);
        assert_eq!(
            suggested(&checkout(), Pr::Is(&merged), Is(Open)),
            removed(ReasonKind::PrMerged, Deleted)
        );
        let stacked = PullRequest {
            base: "other".to_owned(),
            ..merged
        };
        assert_eq!(suggested(&checkout(), Pr::Is(&stacked), Missing), None);
    }

    #[test]
    fn a_closed_pr_finishes_the_work_unless_the_issue_goes_on() {
        let closed = pr(PrState::Closed, HEAD);
        for (issue, expected) in [
            (Missing, removed(ReasonKind::PrClosed, Kept)),
            (Is(Done), removed(ReasonKind::IssueDone, Kept)),
            (Is(Cancelled), removed(ReasonKind::IssueCancelled, Kept)),
            (Is(Open), None),
            (Is(Started), None),
            (LinkedIssue::Unknown, kept(ReasonKind::IssueUnknown)),
        ] {
            let found = suggested(&checkout(), Pr::Is(&closed), issue);
            assert_eq!(found, expected, "{issue:?}");
        }
    }

    #[test]
    fn a_finished_issue_finishes_the_work() {
        // Nobody said that these commits aren't needed.
        assert_eq!(
            suggested(&checkout(), Pr::Missing, Is(Done)),
            kept(ReasonKind::UnmergedCommits)
        );
        assert_eq!(
            suggested(&checkout(), Pr::Missing, Is(Cancelled)),
            removed(ReasonKind::IssueCancelled, Kept)
        );
    }

    #[test]
    fn an_open_pr_prevents_every_suggestion() {
        let open = pr(PrState::Open, HEAD);
        for checkout in [checkout(), integrated(TreesMatch), gone()] {
            for issue in [Missing, Is(Done), Is(Cancelled)] {
                assert_eq!(suggested(&checkout, Pr::Is(&open), issue), None);
            }
        }
    }

    #[test]
    fn a_pr_that_could_be_open_keeps_what_looks_finished() {
        for (checkout, issue) in [
            (integrated(TreesMatch), Missing),
            (gone(), Missing),
            (checkout(), Is(Cancelled)),
        ] {
            let found = suggested(&checkout, Pr::Unknown, issue);
            assert_eq!(found, kept(ReasonKind::PrUnknown));
        }
    }

    #[test]
    fn a_pr_of_an_earlier_branch_with_that_name_does_not_count() {
        for state in [PrState::Merged, PrState::Closed] {
            let earlier = pr(state, "2222");
            for reason in [SameCommit, Ancestor] {
                let new = integrated(reason);
                assert_eq!(suggested(&new, Pr::Is(&earlier), Missing), None);
            }
            // With commits of its own it counts.
            assert!(suggested(&checkout(), Pr::Is(&earlier), Missing).is_some());
        }
    }

    #[test]
    fn commits_added_after_the_merge_keep_the_worktree() {
        let merged = pr(PrState::Merged, "2222");
        let checkout = checkout();
        let decision = decide(&facts(&checkout, Pr::Is(&merged), Missing), false);
        let message = "2 commits not in main, and merged PR #7 ends at another commit";
        let reason = Reason::new(ReasonKind::UnmergedCommits, message);
        assert_eq!(decision, Some(Decision::Keep(reason)));
    }

    #[test]
    fn a_gone_folder_is_removed_although_nothing_is_known_about_it() {
        let gone = gone();
        assert_eq!(
            suggested(&gone, Pr::Missing, Missing),
            Some(Ok((ReasonKind::FolderGone, None)))
        );
        let merged = pr(PrState::Merged, HEAD);
        assert_eq!(
            suggested(&gone, Pr::Is(&merged), Missing),
            removed(ReasonKind::FolderGone, Deleted)
        );
        let closed = pr(PrState::Closed, HEAD);
        assert_eq!(
            suggested(&gone, Pr::Is(&closed), Missing),
            removed(ReasonKind::FolderGone, Kept)
        );
        assert_eq!(
            suggested(&gone, Pr::Missing, Is(Cancelled)),
            removed(ReasonKind::FolderGone, Kept)
        );
    }

    #[test]
    fn every_integration_reason_covers_the_commits() {
        for reason in ALL_REASONS {
            assert_eq!(
                named(&integrated(reason), Pr::Unknown, LinkedIssue::Unknown)
                    .unwrap()
                    .unwrap()
                    .1,
                Some(Deleted)
            );
        }
    }

    #[test]
    fn changes_and_operations_keep_even_abandoned_work() {
        let changed = Checkout {
            has_changes: Some(true),
            ..checkout()
        };
        let merging = Checkout {
            operation: Operation::Is("merge".to_owned()),
            ..checkout()
        };
        for (checkout, kind) in [
            (changed, ReasonKind::UncommittedChanges),
            (merging, ReasonKind::OperationInProgress),
        ] {
            for issue in [Is(Cancelled), Is(Done)] {
                assert_eq!(suggested(&checkout, Pr::Missing, issue), kept(kind));
            }
            let merged = pr(PrState::Merged, HEAD);
            assert_eq!(named(&checkout, Pr::Is(&merged), Missing), kept(kind));
        }
    }

    #[test]
    fn what_could_not_be_checked_keeps_the_worktree() {
        let unknown_changes = Checkout {
            has_changes: None,
            ..integrated(TreesMatch)
        };
        let unknown_operation = Checkout {
            operation: Operation::Unknown,
            ..integrated(TreesMatch)
        };
        let unknown_commits = Checkout {
            ahead: None,
            integration: Integration::Unknown,
            ..checkout()
        };
        for checkout in [&unknown_changes, &unknown_operation, &unknown_commits] {
            for issue in [Is(Done), Is(Cancelled)] {
                let found = suggested(checkout, Pr::Missing, issue);
                assert_eq!(found, kept(ReasonKind::GitStateUnknown));
            }
        }
        // The PR of an earlier branch, or of this one.
        let closed = pr(PrState::Closed, "2222");
        let found = suggested(&unknown_commits, Pr::Is(&closed), Missing);
        assert_eq!(found, kept(ReasonKind::GitStateUnknown));
        // Its last commit was merged, so the comparison isn't needed.
        let merged = pr(PrState::Merged, HEAD);
        let found = suggested(&unknown_commits, Pr::Is(&merged), Missing);
        assert_eq!(found, removed(ReasonKind::PrMerged, Deleted));
    }

    #[test]
    fn a_named_branch_does_not_have_to_be_finished_but_safe() {
        let new = integrated(SameCommit);
        let open = pr(PrState::Open, HEAD);
        for pr in [Pr::Missing, Pr::Unknown, Pr::Is(&open)] {
            assert_eq!(
                named(&new, pr, Missing),
                removed(ReasonKind::SafeToRemove, Deleted)
            );
            assert_eq!(
                named(&checkout(), pr, Is(Started)),
                kept(ReasonKind::UnmergedCommits)
            );
        }
    }

    #[test]
    fn some_worktrees_are_never_removed() {
        let done = || integrated(TreesMatch);
        let main = Checkout {
            is_main: true,
            ..done()
        };
        let detached = Checkout {
            is_detached: true,
            ..done()
        };
        let locked = Checkout {
            is_locked: true,
            ..done()
        };
        let locked_and_gone = Checkout {
            is_locked: true,
            ..gone()
        };
        let twice = Checkout {
            is_duplicate: true,
            ..done()
        };
        for (checkout, kind) in [
            (main, ReasonKind::MainWorktree),
            (detached, ReasonKind::Detached),
        ] {
            assert_eq!(suggested(&checkout, Pr::Missing, Missing), None);
            assert_eq!(named(&checkout, Pr::Missing, Missing), kept(kind));
        }
        for (checkout, kind) in [
            (locked, ReasonKind::Locked),
            (locked_and_gone, ReasonKind::Locked),
            (twice, ReasonKind::CheckedOutTwice),
        ] {
            assert_eq!(suggested(&checkout, Pr::Missing, Missing), kept(kind));
            assert_eq!(named(&checkout, Pr::Missing, Missing), kept(kind));
        }
        for (here, kind) in [
            (Here::Yes, ReasonKind::MoiraRunsHere),
            (Here::Unknown("why".to_owned()), ReasonKind::TabsUnknown),
        ] {
            let done = done();
            let facts = Facts {
                here,
                ..facts(&done, Pr::Missing, Missing)
            };
            for is_named in [false, true] {
                assert_eq!(shorten(decide(&facts, is_named)), kept(kind));
            }
        }
    }
}

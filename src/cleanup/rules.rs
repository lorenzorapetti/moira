//! The rules of cleanup: which Worktrees it suggests, and which it may remove. They only
//! look at facts others gathered.

use serde::Serialize;

use crate::config::StateKind;
use crate::forge::{PrState, PullRequest};
use crate::mismatch::{self, KnownPr, Mismatch};
use crate::wt::{Integration, IntegrationReason, ListedWorktree, Operation};

/// What is known about a worktree now. Nothing in it may be from before cleanup began.
pub struct Facts<'a> {
    pub worktree: &'a ListedWorktree,
    /// None if nobody can tell it.
    pub default_branch: Option<&'a str>,
    pub in_use: InUse,
    pub pr: Pr<'a>,
    pub issue: LinkedIssue,
}

/// Whether something runs in a worktree or its Tabs that a removal would disturb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InUse {
    No,
    ByMoira,
    /// An Agent works or waits for the user, in these words.
    ByAgent(String),
    /// Rex couldn't say what is in its Tabs, for this reason.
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
    ChangesInDefaultBranch,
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
    AgentActive,
    TabsUnknown,
    HooksNeedApproval,
    /// It was fine when moira first looked, but now there is another last commit.
    HeadMoved,
    /// Someone else removed it meanwhile.
    WorktreeMissing,
    OperationInProgress,
    UncommittedChanges,
    UnmergedCommits,
    GitStateUnknown,
    PrUnknown,
    IssueUnknown,
    // Why it is still there although it should have been removed.
    RemoveFailed,
}

impl Reason {
    pub fn new(kind: ReasonKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn head_moved() -> Self {
        let message = "its last commit changed since moira checked it";
        Self::new(ReasonKind::HeadMoved, message)
    }

    pub fn tabs_unknown(reason: &str) -> Self {
        let message = format!("couldn't check its Tabs: {reason}");
        Self::new(ReasonKind::TabsUnknown, message)
    }
}

/// What happens to the branch of a removed Worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchOutcome {
    Deleted,
    Kept,
}

/// What to do with the branch of a Worktree that is removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchPlan {
    /// `wt` sees that it is merged and deletes it.
    Delete,
    /// Only its PR shows that it is merged, so `wt` has to be told to delete it.
    ForceDelete,
    /// The work was abandoned, not merged.
    Keep,
    /// Only `wt` can tell: it deletes the branch if that is merged.
    LeaveToWt,
}

impl BranchPlan {
    /// What will happen to the branch, if moira can tell.
    pub fn expected(self) -> Option<BranchOutcome> {
        match self {
            Self::Delete | Self::ForceDelete => Some(BranchOutcome::Deleted),
            Self::Keep => Some(BranchOutcome::Kept),
            Self::LeaveToWt => None,
        }
    }
}

/// What cleanup would do with a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Remove { reason: Reason, branch: BranchPlan },
    Keep(Reason),
}

/// Whether the work is over, with what shows it.
enum Finished<T> {
    Yes(T),
    No,
    /// It looks like it, but this couldn't be checked.
    Unsure(Reason),
}

/// Decides about a worktree. None if it isn't Finished, so that cleanup doesn't suggest
/// it. One the user named doesn't have to be.
pub fn decide(facts: &Facts, is_named: bool) -> Option<Decision> {
    let finished = facts.finished();
    // To moira, these two aren't Worktrees. In the middle of a rebase, one is detached but
    // still has its branch.
    let worktree = facts.worktree;
    let is_other = worktree.is_main || (worktree.is_detached && worktree.branch.is_none());
    if !is_named && (is_other || matches!(finished, Finished::No)) {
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
    fn finished(&self) -> Finished<Reason> {
        if matches!(self.pr, Pr::Is(pr) if pr.state == PrState::Open) {
            return Finished::No;
        }
        let Some(evidence) = self.evidence() else {
            return match self.finishing_pr() {
                Finished::Unsure(reason) => Finished::Unsure(reason),
                Finished::Yes(_) | Finished::No => Finished::No,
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
        let worktree = self.worktree;
        if worktree.is_gone {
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
        ) = worktree.integration
        {
            let message = format!("its changes are in {}", self.default_name());
            return Some(Reason::new(ReasonKind::ChangesInDefaultBranch, message));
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
        let worktree = self.worktree;
        let (kind, message) = if worktree.is_main {
            (ReasonKind::MainWorktree, "it is the main worktree")
        } else if worktree.is_detached {
            if let Operation::Is(name) = &worktree.operation {
                return Some(in_progress(name));
            }
            (ReasonKind::Detached, "it is on no branch now")
        } else if worktree.is_locked {
            (ReasonKind::Locked, "it is locked")
        } else if worktree.is_duplicate {
            let message = "its branch is checked out in two worktrees";
            (ReasonKind::CheckedOutTwice, message)
        } else {
            return match &self.in_use {
                InUse::No => None,
                InUse::ByMoira => Some(Reason::new(
                    ReasonKind::MoiraRunsHere,
                    "moira is running here",
                )),
                InUse::ByAgent(message) => Some(Reason::new(ReasonKind::AgentActive, message)),
                InUse::Unknown(reason) => Some(Reason::tabs_unknown(reason)),
            };
        };
        Some(Reason::new(kind, message))
    }

    /// What happens to the branch if removing the Worktree loses nothing, or else why it
    /// would.
    fn safe_to_remove(&self) -> Result<BranchPlan, Reason> {
        let worktree = self.worktree;
        let is_abandoned = self.is_abandoned();
        if worktree.is_gone {
            // No files are left to lose, and nothing is known about its commits.
            return Ok(if self.is_merged_head() {
                BranchPlan::ForceDelete
            } else if is_abandoned {
                BranchPlan::Keep
            } else {
                BranchPlan::LeaveToWt
            });
        }
        match &worktree.operation {
            Operation::None => {}
            Operation::Unknown => return Err(cant_check_files()),
            Operation::Is(name) => return Err(in_progress(name)),
        }
        match worktree.has_changes {
            Some(false) => {}
            Some(true) => {
                let message = "it has uncommitted changes";
                return Err(Reason::new(ReasonKind::UncommittedChanges, message));
            }
            None => return Err(cant_check_files()),
        }
        match worktree.integration {
            Integration::By(_) => Ok(BranchPlan::Delete),
            _ if self.is_merged_head() => Ok(BranchPlan::ForceDelete),
            Integration::Unknown => Err(cant_check_commits()),
            Integration::None if is_abandoned => Ok(BranchPlan::Keep),
            Integration::None => Err(self.uncovered()),
        }
    }

    /// Says which commits would be lost.
    fn uncovered(&self) -> Reason {
        let commits = match self.worktree.ahead {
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

    /// Whether its PR shows that the work is over.
    fn finishing_pr(&self) -> Finished<&'a PullRequest> {
        let Pr::Is(pr) = self.pr else {
            return Finished::No;
        };
        let is_about_these = self.is_about_these_commits(pr);
        if is_about_these == Some(false) {
            return Finished::No;
        }
        match (pr.state, self.default_branch, self.issue) {
            (PrState::Open, ..) => return Finished::No,
            (PrState::Merged, None, _) => {
                let message = format!(
                    "PR #{} was merged into {}, but the default branch couldn't be found",
                    pr.number, pr.base
                );
                return Finished::Unsure(Reason::new(ReasonKind::GitStateUnknown, message));
            }
            (PrState::Merged, Some(default), _) if pr.base != default => return Finished::No,
            // The work goes on.
            (PrState::Closed, _, LinkedIssue::Is(kind)) if !kind.is_done_or_cancelled() => {
                return Finished::No;
            }
            (PrState::Closed, _, LinkedIssue::Unknown) => {
                let message = format!(
                    "PR #{} was closed, but its Issue couldn't be checked",
                    pr.number
                );
                return Finished::Unsure(Reason::new(ReasonKind::IssueUnknown, message));
            }
            (PrState::Merged | PrState::Closed, ..) => {}
        }
        match is_about_these {
            Some(_) => Finished::Yes(pr),
            None => Finished::Unsure(cant_check_commits()),
        }
    }

    /// Whether this PR is about the commits here. A merged or closed one can also be from
    /// an earlier branch of the same name, which shows in a Worktree without commits of
    /// its own. None if moira can't tell.
    fn is_about_these_commits(&self, pr: &PullRequest) -> Option<bool> {
        if pr.state == PrState::Open || self.is_head(pr) {
            return Some(true);
        }
        match (self.worktree.ahead, self.worktree.integration) {
            (Some(ahead), _) => Some(ahead > 0),
            (None, Integration::None) => Some(true),
            (None, _) => None,
        }
    }

    /// Its PR, if that was merged into the default branch.
    fn merged_pr(&self) -> Option<&'a PullRequest> {
        match self.finishing_pr() {
            Finished::Yes(pr) if pr.state == PrState::Merged => Some(pr),
            _ => None,
        }
    }

    /// Its PR, if that was closed without merging and the work doesn't go on.
    fn abandoned_pr(&self) -> Option<&'a PullRequest> {
        match self.finishing_pr() {
            Finished::Yes(pr) if pr.state == PrState::Closed => Some(pr),
            _ => None,
        }
    }

    /// What disagrees about whether the work is over.
    pub fn mismatch(&self) -> Option<Mismatch> {
        let LinkedIssue::Is(kind) = self.issue else {
            return None;
        };
        let pr = match self.pr {
            Pr::Is(pr) if self.is_about_these_commits(pr) == Some(false) => KnownPr::Missing,
            Pr::Is(pr) => KnownPr::Is(pr.state),
            Pr::Missing => KnownPr::Missing,
            Pr::Unknown => KnownPr::Unknown,
        };
        mismatch::find(kind, pr, self.worktree.has_unmerged_commits())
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
        self.worktree.head.as_deref() == Some(&pr.head_commit)
    }

    fn default_name(&self) -> &'a str {
        self.default_branch.unwrap_or("the default branch")
    }
}

fn in_progress(operation: &str) -> Reason {
    let message = format!("a {operation} is in progress");
    Reason::new(ReasonKind::OperationInProgress, message)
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
    fn worktree() -> ListedWorktree {
        ListedWorktree {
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
    fn integrated(reason: IntegrationReason) -> ListedWorktree {
        let ahead = match reason {
            SameCommit | Ancestor => 0,
            _ => 2,
        };
        ListedWorktree {
            ahead: Some(ahead),
            integration: Integration::By(reason),
            ..worktree()
        }
    }

    /// As `wt` says it of a worktree whose folder is gone.
    fn gone() -> ListedWorktree {
        ListedWorktree {
            is_gone: true,
            has_changes: None,
            operation: Operation::Unknown,
            ahead: None,
            integration: Integration::Unknown,
            ..worktree()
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

    fn facts<'a>(worktree: &'a ListedWorktree, pr: Pr<'a>, issue: LinkedIssue) -> Facts<'a> {
        Facts {
            worktree,
            default_branch: Some("main"),
            in_use: InUse::No,
            pr,
            issue,
        }
    }

    /// The kind of the reason and the branch if it would be removed, or else only the
    /// kind of the reason to keep it.
    type Short = Option<Result<(ReasonKind, Option<BranchOutcome>), ReasonKind>>;

    fn shorten(decision: Option<Decision>) -> Short {
        Some(match decision? {
            Decision::Remove { reason, branch } => Ok((reason.kind, branch.expected())),
            Decision::Keep(reason) => Err(reason.kind),
        })
    }

    fn suggested(worktree: &ListedWorktree, pr: Pr, issue: LinkedIssue) -> Short {
        shorten(decide(&facts(worktree, pr, issue), false))
    }

    fn named(worktree: &ListedWorktree, pr: Pr, issue: LinkedIssue) -> Short {
        shorten(decide(&facts(worktree, pr, issue), true))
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
            assert_eq!(found, removed(ReasonKind::ChangesInDefaultBranch, Deleted));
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
            assert_eq!(suggested(&worktree(), Pr::Missing, issue), None);
        }
        assert_eq!(suggested(&worktree(), Pr::Unknown, Missing), None);
    }

    #[test]
    fn a_merged_pr_finishes_the_work_only_in_the_default_branch() {
        let merged = pr(PrState::Merged, HEAD);
        assert_eq!(
            suggested(&worktree(), Pr::Is(&merged), Is(Open)),
            removed(ReasonKind::PrMerged, Deleted)
        );
        let stacked = PullRequest {
            base: "other".to_owned(),
            ..merged
        };
        assert_eq!(suggested(&worktree(), Pr::Is(&stacked), Missing), None);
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
            let found = suggested(&worktree(), Pr::Is(&closed), issue);
            assert_eq!(found, expected, "{issue:?}");
        }
    }

    #[test]
    fn a_finished_issue_finishes_the_work() {
        // Nobody said that these commits aren't needed.
        assert_eq!(
            suggested(&worktree(), Pr::Missing, Is(Done)),
            kept(ReasonKind::UnmergedCommits)
        );
        assert_eq!(
            suggested(&worktree(), Pr::Missing, Is(Cancelled)),
            removed(ReasonKind::IssueCancelled, Kept)
        );
    }

    #[test]
    fn an_open_pr_prevents_every_suggestion() {
        let open = pr(PrState::Open, HEAD);
        for worktree in [worktree(), integrated(TreesMatch), gone()] {
            for issue in [Missing, Is(Done), Is(Cancelled)] {
                assert_eq!(suggested(&worktree, Pr::Is(&open), issue), None);
            }
        }
    }

    #[test]
    fn a_pr_that_could_be_open_keeps_what_looks_finished() {
        for (worktree, issue) in [
            (integrated(TreesMatch), Missing),
            (gone(), Missing),
            (worktree(), Is(Cancelled)),
        ] {
            let found = suggested(&worktree, Pr::Unknown, issue);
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
            assert!(suggested(&worktree(), Pr::Is(&earlier), Missing).is_some());
        }
    }

    #[test]
    fn commits_added_after_the_merge_keep_the_worktree() {
        let merged = pr(PrState::Merged, "2222");
        let worktree = worktree();
        let decision = decide(&facts(&worktree, Pr::Is(&merged), Missing), false);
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
        let changed = ListedWorktree {
            has_changes: Some(true),
            ..worktree()
        };
        let merging = ListedWorktree {
            operation: Operation::Is("merge".to_owned()),
            ..worktree()
        };
        for (worktree, kind) in [
            (changed, ReasonKind::UncommittedChanges),
            (merging, ReasonKind::OperationInProgress),
        ] {
            for issue in [Is(Cancelled), Is(Done)] {
                assert_eq!(suggested(&worktree, Pr::Missing, issue), kept(kind));
            }
            let merged = pr(PrState::Merged, HEAD);
            assert_eq!(named(&worktree, Pr::Is(&merged), Missing), kept(kind));
        }
    }

    #[test]
    fn a_rebase_keeps_the_worktree_although_it_is_detached() {
        let rebasing = ListedWorktree {
            is_detached: true,
            operation: Operation::Is("rebase".to_owned()),
            ..worktree()
        };
        let expected = kept(ReasonKind::OperationInProgress);
        assert_eq!(suggested(&rebasing, Pr::Missing, Is(Done)), expected);
        assert_eq!(named(&rebasing, Pr::Missing, Missing), expected);
        assert_eq!(suggested(&rebasing, Pr::Missing, Missing), None);
    }

    #[test]
    fn a_merged_pr_without_a_known_default_branch_keeps_the_worktree() {
        let worktree = worktree();
        let merged = pr(PrState::Merged, HEAD);
        let facts = Facts {
            default_branch: None,
            ..facts(&worktree, Pr::Is(&merged), Missing)
        };
        let found = shorten(decide(&facts, false));
        assert_eq!(found, kept(ReasonKind::GitStateUnknown));
    }

    #[test]
    fn a_pr_that_cannot_finish_the_work_is_not_suggested_when_commits_are_unknown() {
        let unknown = ListedWorktree {
            ahead: None,
            integration: Integration::Unknown,
            ..worktree()
        };
        let stacked = PullRequest {
            base: "other".to_owned(),
            ..pr(PrState::Merged, "2222")
        };
        assert_eq!(suggested(&unknown, Pr::Is(&stacked), Missing), None);
        let closed = pr(PrState::Closed, "2222");
        assert_eq!(suggested(&unknown, Pr::Is(&closed), Is(Started)), None);
    }

    #[test]
    fn a_pr_of_an_earlier_branch_is_no_mismatch() {
        let earlier = pr(PrState::Merged, "2222");
        let new = integrated(SameCommit);
        let found = facts(&new, Pr::Is(&earlier), Is(Started)).mismatch();
        assert_eq!(found, None);
        let worktree = worktree();
        let found = facts(&worktree, Pr::Is(&earlier), Is(Started)).mismatch();
        assert_eq!(found, Some(Mismatch::MergedButIssueOpen));
    }

    #[test]
    fn what_could_not_be_checked_keeps_the_worktree() {
        let unknown_changes = ListedWorktree {
            has_changes: None,
            ..integrated(TreesMatch)
        };
        let unknown_operation = ListedWorktree {
            operation: Operation::Unknown,
            ..integrated(TreesMatch)
        };
        let unknown_commits = ListedWorktree {
            ahead: None,
            integration: Integration::Unknown,
            ..worktree()
        };
        for worktree in [&unknown_changes, &unknown_operation, &unknown_commits] {
            for issue in [Is(Done), Is(Cancelled)] {
                let found = suggested(worktree, Pr::Missing, issue);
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
                named(&worktree(), pr, Is(Started)),
                kept(ReasonKind::UnmergedCommits)
            );
        }
    }

    #[test]
    fn wt_is_told_to_delete_a_branch_only_if_just_its_pr_shows_the_merge() {
        let merged = pr(PrState::Merged, HEAD);
        let closed = pr(PrState::Closed, HEAD);
        let plan = |worktree: &ListedWorktree, pr: Pr| {
            let decision = decide(&facts(worktree, pr, Missing), true);
            match decision.unwrap() {
                Decision::Remove { branch, .. } => branch,
                Decision::Keep(reason) => panic!("{reason:?}"),
            }
        };
        for reason in ALL_REASONS {
            let integrated = integrated(reason);
            for pr in [Pr::Is(&merged), Pr::Is(&closed), Pr::Missing] {
                assert_eq!(plan(&integrated, pr), BranchPlan::Delete);
            }
        }
        assert_eq!(plan(&worktree(), Pr::Is(&merged)), BranchPlan::ForceDelete);
        assert_eq!(plan(&worktree(), Pr::Is(&closed)), BranchPlan::Keep);
        assert_eq!(plan(&gone(), Pr::Is(&merged)), BranchPlan::ForceDelete);
        assert_eq!(plan(&gone(), Pr::Is(&closed)), BranchPlan::Keep);
        assert_eq!(plan(&gone(), Pr::Missing), BranchPlan::LeaveToWt);
    }

    #[test]
    fn some_worktrees_are_never_removed() {
        let done = || integrated(TreesMatch);
        let main = ListedWorktree {
            is_main: true,
            ..done()
        };
        let detached = ListedWorktree {
            branch: None,
            is_detached: true,
            ..done()
        };
        let locked = ListedWorktree {
            is_locked: true,
            ..done()
        };
        let locked_and_gone = ListedWorktree {
            is_locked: true,
            ..gone()
        };
        let twice = ListedWorktree {
            is_duplicate: true,
            ..done()
        };
        for (worktree, kind) in [
            (main, ReasonKind::MainWorktree),
            (detached, ReasonKind::Detached),
        ] {
            assert_eq!(suggested(&worktree, Pr::Missing, Missing), None);
            assert_eq!(named(&worktree, Pr::Missing, Missing), kept(kind));
        }
        for (worktree, kind) in [
            (locked, ReasonKind::Locked),
            (locked_and_gone, ReasonKind::Locked),
            (twice, ReasonKind::CheckedOutTwice),
        ] {
            assert_eq!(suggested(&worktree, Pr::Missing, Missing), kept(kind));
            assert_eq!(named(&worktree, Pr::Missing, Missing), kept(kind));
        }
        for (in_use, kind) in [
            (InUse::ByMoira, ReasonKind::MoiraRunsHere),
            (InUse::ByAgent("why".to_owned()), ReasonKind::AgentActive),
            (InUse::Unknown("why".to_owned()), ReasonKind::TabsUnknown),
        ] {
            let done = done();
            let facts = Facts {
                in_use,
                ..facts(&done, Pr::Missing, Missing)
            };
            for is_named in [false, true] {
                assert_eq!(shorten(decide(&facts, is_named)), kept(kind));
            }
        }
    }
}

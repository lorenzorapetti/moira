//! What the tests of the dashboard show.

use crate::cache::{LastRefresh, SourceId};
use crate::clock::Time;
use crate::config::{StateKind, TrackerKind};
use crate::error::Error;
use crate::forge::{Checks, Counts, Mergeability, PrState, PullRequest};
use crate::list::{Details, Issue, ListedIssue, PrLookup, Row, SourceRow, Worktree};
use crate::tracker::{Extra, Position};
use crate::wt::{Changes, Divergence, GitState};

/// The states of the Tracker, in its order. It has no position for any other.
const STATES: [&str; 6] = ["Backlog", "Todo", "Started", "Doing", "In Review", "Done"];

/// The Orbit account `lab`, which is due for a refresh or not.
pub fn source(is_due: bool) -> SourceRow {
    SourceRow {
        source: SourceId {
            name: "lab".to_owned(),
            kind: crate::cache::SourceKind::Tracker(TrackerKind::Orbit),
        },
        age: Some(0),
        never_fetched: Vec::new(),
        error: None,
        is_due,
        low_budget_left: None,
    }
}

/// An open PR that waits for nothing.
pub fn pr() -> PullRequest {
    PullRequest {
        number: 51,
        title: "Fix the login".to_owned(),
        url: "https://github.com/acme/shop/pull/51".to_owned(),
        state: PrState::Open,
        draft: false,
        base: "main".to_owned(),
        head_commit: "1111111".to_owned(),
        reviews: None,
        mergeability: Mergeability::Mergeable,
        checks: checks(Counts {
            passed: 7,
            ..Counts::default()
        }),
    }
}

pub fn checks(counts: Counts) -> Option<Checks> {
    counts.sum_up()
}

pub fn pr_with_running_checks() -> PullRequest {
    let counts = Counts {
        passed: 5,
        pending: 2,
        ..Counts::default()
    };
    PullRequest {
        checks: checks(counts),
        ..pr()
    }
}

/// One failed already, while others still run.
pub fn pr_with_a_failed_and_running_checks() -> PullRequest {
    let counts = Counts {
        failed: 1,
        pending: 4,
        ..Counts::default()
    };
    PullRequest {
        checks: checks(counts),
        ..pr()
    }
}

/// The Forge still computes whether it can be merged.
pub fn pr_with_unknown_mergeability() -> PullRequest {
    PullRequest {
        mergeability: Mergeability::Unknown,
        ..pr()
    }
}

pub fn last(at: Time) -> LastRefresh {
    LastRefresh {
        at: Some(at),
        tried: Some(at),
        error: None,
    }
}

/// It answered last at this time, and failed since then.
pub fn failed(at: Option<Time>, error: Error) -> LastRefresh {
    LastRefresh {
        at,
        tried: at.map(|at| at + 1),
        error: Some(error),
    }
}

/// The Project `shop` with one Worktree, whose PR was looked up at this time.
pub fn project_with_pr(pr: PullRequest, at: Time) -> Row {
    let mut worktree = worktree("shop", "login");
    worktree.pr = Some(pr);
    let mut project = project("shop", vec![worktree]);
    project.forge = Some(last(at));
    project
}

/// It uses the account `lab`.
pub fn project(name: &str, worktrees: Vec<Worktree>) -> Row {
    Row {
        name: name.to_owned(),
        path: format!("/code/{name}"),
        missing: false,
        old: false,
        error: None,
        session_id: None,
        branch: Some("main".to_owned()),
        worktrees,
        unmanaged: Vec::new(),
        account: Some("lab".to_owned()),
        scope: Vec::new(),
        issues: Vec::new(),
        every_issue: Vec::new(),
        tracker: None,
        every_issue_refresh: None,
        forge: None,
    }
}

/// A clean Worktree of this Project without an Issue, a PR or a Tab.
pub fn worktree(project: &str, branch: &str) -> Worktree {
    Worktree {
        branch: branch.to_owned(),
        path: format!("/code/{project}.{branch}"),
        git: git(0, 0, None),
        issue: None,
        pr: None,
        pr_lookup: PrLookup::Done,
        pr_fetched: None,
        tabs: Vec::new(),
    }
}

/// The lines are those added and deleted.
pub fn git(ahead: u64, behind: u64, lines: Option<(u64, u64)>) -> GitState {
    let (added, deleted) = lines.unwrap_or_default();
    GitState {
        changes: Some(Changes {
            is_any: lines.is_some(),
            added,
            deleted,
        }),
        divergence: Some(Divergence { ahead, behind }),
        has_conflicts: false,
        has_unmerged_commits: false,
    }
}

/// The stored link to an Issue in the State category of its kind.
pub fn issue(key: &str, title: &str, state: &str, kind: StateKind) -> Issue {
    Issue {
        key: key.to_owned(),
        guess: false,
        shared: false,
        details: Some(details(key, title, state, kind)),
        fetched: None,
        error: None,
    }
}

/// One of the listed Issues, fetched at this time.
pub fn listed(key: &str, title: &str, state: &str, kind: StateKind, at: Time) -> ListedIssue {
    ListedIssue {
        key: key.to_owned(),
        details: details(key, title, state, kind),
        fetched: Some(at),
    }
}

fn details(key: &str, title: &str, state: &str, kind: StateKind) -> Details {
    let category = match kind {
        StateKind::Open => "Open",
        StateKind::Started => "Started",
        StateKind::Done => "Done",
        StateKind::Cancelled => "Cancelled",
    };
    let states = (0_u32..).zip(STATES);
    let mut position = states.filter(|(_, known)| *known == state);
    Details {
        position: position.next().map(|(at, _)| Position::new(at.into())),
        title: title.to_owned(),
        url: format!("https://linear.app/acme/issue/{key}"),
        state: state.to_owned(),
        category: category.to_owned(),
        kind,
        is_in_current_cycle: None,
        extra: Extra::default(),
    }
}

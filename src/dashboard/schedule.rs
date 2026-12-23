//! When the dashboard reads and refreshes what it shows.

use std::collections::HashMap;

use crate::clock::Time;
use crate::config;
use crate::list::{Row, SourceRow};

const SECOND: Time = 1000;
/// How often to run `wt list` and to look for what other processes changed.
const READ: Time = 5 * SECOND;
/// How old a PR may get while its checks run or its mergeability is computed.
const PENDING_MAX_AGE: Time = 15 * SECOND;
/// How long to ask that often about the same commit.
const PENDING_FOR: Time = 30 * 60 * SECOND;
/// How old everybody's Issues may get while they are shown, if the user asks for them
/// without automatic refreshes.
const EVERY_ISSUE_MAX_AGE: Time = 5 * 60 * SECOND;
/// How long to leave the sources alone after an automatic refresh. Normally the cache
/// knows when they are due, but it can be impossible to write.
const REST: Time = 10 * SECOND;

/// Where to read the Worktrees from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reading {
    Cached,
    Live,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// Everything, because the user wants it now. Everybody's Issues only if they are
    /// shown.
    Typed { every_issue: bool },
    /// What is older than this.
    Old { max_age: Time },
    /// The PRs of the Projects at these paths, if they are older than this.
    Pending {
        projects: Vec<String>,
        /// None if the user just made a Worktree there.
        max_age: Option<Time>,
    },
    /// Everybody's Issues in the Projects at these paths, if they are older than this.
    EveryIssue {
        projects: Vec<String>,
        /// None if the user just asked for them.
        max_age: Option<Time>,
    },
}

impl Refresh {
    /// Whether the user asked for it and waits for what comes of it.
    pub fn is_typed(&self) -> bool {
        matches!(
            self,
            Self::Typed { .. } | Self::EveryIssue { max_age: None, .. }
        )
    }
}

/// One kind of refresh, of which only one runs at a time.
#[derive(Default)]
struct Slot {
    is_running: bool,
    ended: Option<Time>,
}

impl Slot {
    fn start(&mut self) {
        self.is_running = true;
    }

    fn end(&mut self, now: Time) {
        self.is_running = false;
        self.ended = Some(now);
    }

    fn is_free(&self, now: Time) -> bool {
        !self.is_running && is_over(self.ended, REST, now)
    }
}

/// A commit whose PR isn't settled.
#[derive(PartialEq, Eq, Hash)]
struct Unsettled {
    /// The path of its Project.
    project: String,
    branch: String,
    commit: String,
}

pub struct Schedule {
    max_age: Option<Time>,
    max_age_unseen: Option<Time>,
    is_focused: bool,
    is_reading: bool,
    /// What to read as soon as possible.
    wanted: Option<Reading>,
    /// When the last read began that wasn't only for a refresh.
    read_at: Option<Time>,
    typed: Slot,
    old: Slot,
    pending: Slot,
    every_issue: Slot,
    /// The Projects that got a Worktree since their PRs were last asked for.
    affected: Vec<String>,
    /// Everybody's Issues are shown.
    shows_every_issue: bool,
    /// The user just asked for them, so they are fetched even without automatic refreshes.
    wants_every_issue: bool,
    /// Since when each is known to be unsettled, not counting before the first focus.
    unsettled: HashMap<Unsettled, Time>,
}

impl Schedule {
    /// A terminal that says nothing about its focus counts as focused.
    pub fn new(refresh: &config::Refresh) -> Self {
        Self {
            max_age: refresh.max_age(),
            max_age_unseen: refresh.max_age_unseen(),
            is_focused: true,
            is_reading: false,
            wanted: Some(Reading::Live),
            read_at: None,
            typed: Slot::default(),
            old: Slot::default(),
            pending: Slot::default(),
            every_issue: Slot::default(),
            affected: Vec::new(),
            shows_every_issue: false,
            wants_every_issue: false,
            unsettled: HashMap::new(),
        }
    }

    /// How old something may get, or None if nothing is refreshed automatically.
    pub fn max_age(&self) -> Option<Time> {
        if self.is_focused {
            self.max_age
        } else {
            self.max_age_unseen
        }
    }

    pub fn set_focused(&mut self, is_focused: bool) {
        if is_focused && !self.is_focused {
            self.wanted = Some(Reading::Live);
        }
        self.is_focused = is_focused;
    }

    /// Something changed in the cache.
    pub fn cache_changed(&mut self) {
        self.wanted = self.wanted.max(Some(Reading::Cached));
    }

    /// The user opened a Worktree, which is new in the Project at this path, if any.
    pub fn opened(&mut self, new_in: Option<String>) {
        self.wanted = Some(Reading::Live);
        self.affected.extend(new_in);
    }

    /// Whether to fetch everybody's Issues from now on.
    pub fn show_every_issue(&mut self, shows: bool) {
        self.shows_every_issue = shows;
        self.wants_every_issue = shows;
        // The refresh starts after it.
        self.cache_changed();
    }

    /// The user wants everything now. None if that is being done already.
    pub fn refresh_now(&mut self) -> Option<Refresh> {
        self.wanted = Some(Reading::Live);
        if self.typed.is_running {
            return None;
        }
        self.typed.start();
        Some(Refresh::Typed {
            every_issue: self.shows_every_issue,
        })
    }

    /// What to read now, if anything. Say `read_ended` when that is done.
    pub fn next_read(&mut self, now: Time) -> Option<Reading> {
        if self.is_reading {
            return None;
        }
        let regular = if self.is_focused {
            Reading::Live
        } else {
            Reading::Cached
        };
        let is_due = is_over(self.read_at, READ, now);
        let reading = self.wanted.take().max(is_due.then_some(regular))?;
        if reading >= regular {
            self.read_at = Some(now);
        }
        self.is_reading = true;
        Some(reading)
    }

    pub fn read_ended(&mut self) {
        self.is_reading = false;
    }

    /// What to refresh, now that this is known. Say `refresh_ended` when that is done.
    pub fn next_refresh(
        &mut self,
        projects: &[Row],
        sources: &[SourceRow],
        now: Time,
    ) -> Option<Refresh> {
        let pending = self.find_pending(projects, now);
        if let Some(max_age) = self.max_age()
            && sources.iter().any(|source| source.is_due)
            && self.old.is_free(now)
        {
            self.old.start();
            return Some(Refresh::Old { max_age });
        }
        if let Some(refresh) = self.next_every_issue(projects, now) {
            return Some(refresh);
        }
        self.max_age()?;
        // The branch of a new Worktree can have a PR already.
        if !self.affected.is_empty() && !self.pending.is_running {
            self.pending.start();
            return Some(Refresh::Pending {
                projects: std::mem::take(&mut self.affected),
                // It waits for its turn: an automatic one would do nothing while
                // something else asks the Forge.
                max_age: None,
            });
        }
        if pending.is_empty() || !self.is_focused || !self.pending.is_free(now) {
            return None;
        }
        self.pending.start();
        Some(Refresh::Pending {
            projects: pending,
            max_age: Some(PENDING_MAX_AGE),
        })
    }

    fn next_every_issue(&mut self, projects: &[Row], now: Time) -> Option<Refresh> {
        // The others ask the same Trackers, which leave out who comes second.
        let is_free = !self.old.is_running && !self.typed.is_running;
        if !self.shows_every_issue || !is_free || !self.every_issue.is_free(now) {
            return None;
        }
        let is_wanted = std::mem::take(&mut self.wants_every_issue);
        let max_age = match self.max_age_unseen {
            Some(max_age) => max_age,
            None if is_wanted => EVERY_ISSUE_MAX_AGE,
            None => return None,
        };
        let old = projects.iter().filter(|project| {
            let last = project.every_issue_refresh.as_ref();
            last.is_some_and(|last| is_over(last.tried.max(last.at), max_age, now))
        });
        let projects: Vec<String> = old.map(|project| project.path.clone()).collect();
        if projects.is_empty() {
            return None;
        }
        self.every_issue.start();
        // An automatic one would do nothing while another process asks the Tracker.
        let max_age = (!is_wanted).then_some(max_age);
        Some(Refresh::EveryIssue { projects, max_age })
    }

    pub fn refresh_ended(&mut self, refresh: &Refresh, now: Time) {
        match refresh {
            Refresh::Typed { .. } => &mut self.typed,
            Refresh::Old { .. } => &mut self.old,
            Refresh::Pending { .. } => &mut self.pending,
            Refresh::EveryIssue { .. } => &mut self.every_issue,
        }
        .end(now);
        self.cache_changed();
    }

    /// The Projects whose PRs are worth another look already. Also notes which PRs are
    /// unsettled, and since when.
    fn find_pending(&mut self, projects: &[Row], now: Time) -> Vec<String> {
        let mut unsettled = HashMap::new();
        let mut pending = Vec::new();
        for project in projects {
            let mut is_pending = false;
            for worktree in &project.worktrees {
                let Some(pr) = worktree.pr.as_ref().filter(|pr| pr.is_unsettled()) else {
                    continue;
                };
                let id = Unsettled {
                    project: project.path.clone(),
                    branch: worktree.branch.clone(),
                    commit: pr.head_commit.clone(),
                };
                let known = self.unsettled.get(&id).copied();
                // Without the focus nobody asks that often, so the time doesn't start.
                let Some(since) = known.or(self.is_focused.then_some(now)) else {
                    continue;
                };
                is_pending |= !is_over(Some(since), PENDING_FOR, now);
                unsettled.insert(id, since);
            }
            let last = project.forge.as_ref();
            let tried = last.and_then(|last| last.tried.max(last.at));
            if is_pending && is_over(tried, PENDING_MAX_AGE, now) {
                pending.push(project.path.clone());
            }
        }
        self.unsettled = unsettled;
        pending
    }
}

/// Whether this much time passed since then. A time in the future comes from a clock
/// that was wrong.
fn is_over(since: Option<Time>, time: Time, now: Time) -> bool {
    let passed = since.and_then(|since| now.checked_sub(since));
    passed.is_none_or(|passed| passed >= time)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::fixtures;

    const MINUTE: Time = 60 * SECOND;
    const NOW: Time = 1000 * MINUTE;

    fn schedule() -> Schedule {
        Schedule::new(&config::Refresh::default())
    }

    /// Reads at this time, if it is time for that.
    fn read(schedule: &mut Schedule, now: Time) -> Option<Reading> {
        let reading = schedule.next_read(now);
        if reading.is_some() {
            assert_eq!(schedule.next_read(now + MINUTE), None, "one at a time");
            schedule.read_ended();
        }
        reading
    }

    #[test]
    fn wt_runs_every_5_s_but_only_with_the_focus() {
        let mut schedule = schedule();
        assert_eq!(read(&mut schedule, NOW), Some(Reading::Live));
        assert_eq!(read(&mut schedule, NOW + 5 * SECOND - 1), None);
        assert_eq!(read(&mut schedule, NOW + 5 * SECOND), Some(Reading::Live));

        schedule.set_focused(false);
        assert_eq!(read(&mut schedule, NOW + 9 * SECOND), None);
        let later = NOW + 10 * SECOND;
        assert_eq!(read(&mut schedule, later), Some(Reading::Cached));

        // At once, but only the first time the terminal says so.
        schedule.set_focused(true);
        assert_eq!(read(&mut schedule, later + 1), Some(Reading::Live));
        schedule.set_focused(true);
        assert_eq!(read(&mut schedule, later + 2), None);
    }

    #[test]
    fn a_refresh_shows_at_once_and_does_not_put_off_wt() {
        let mut schedule = schedule();
        read(&mut schedule, NOW);
        schedule.cache_changed();
        assert_eq!(read(&mut schedule, NOW + 4 * SECOND), Some(Reading::Cached));
        assert_eq!(read(&mut schedule, NOW + 5 * SECOND), Some(Reading::Live));
    }

    #[test]
    fn what_is_old_is_refreshed_at_its_age_for_the_focus() {
        let mut schedule = schedule();
        let new = [fixtures::source(false)];
        let old = [fixtures::source(true)];
        assert_eq!(schedule.next_refresh(&[], &new, NOW), None);
        let refresh = schedule.next_refresh(&[], &old, NOW).unwrap();
        assert_eq!(refresh, Refresh::Old { max_age: MINUTE });

        // One at a time, with a rest.
        assert_eq!(schedule.next_refresh(&[], &old, NOW + MINUTE), None);
        schedule.refresh_ended(&refresh, NOW + MINUTE);
        assert_eq!(schedule.next_refresh(&[], &old, NOW + MINUTE + 1), None);

        schedule.set_focused(false);
        let max_age = 5 * MINUTE;
        assert_eq!(
            schedule.next_refresh(&[], &old, NOW + 2 * MINUTE),
            Some(Refresh::Old { max_age })
        );
    }

    #[test]
    fn a_pr_that_is_not_settled_is_looked_up_every_15_s_for_30_min() {
        for pr in [
            fixtures::pr_with_running_checks(),
            fixtures::pr_with_a_failed_and_running_checks(),
            fixtures::pr_with_unknown_mergeability(),
        ] {
            let mut schedule = schedule();
            let projects = |tried| [fixtures::project_with_pr(pr.clone(), tried)];
            let pending = Some(Refresh::Pending {
                projects: vec!["/code/shop".to_owned()],
                max_age: Some(15 * SECOND),
            });
            let next = |schedule: &mut Schedule, age, now| {
                let next = schedule.next_refresh(&projects(now - age), &[], now);
                if let Some(refresh) = &next {
                    schedule.refresh_ended(refresh, now);
                }
                next
            };

            assert_eq!(next(&mut schedule, 15 * SECOND - 1, NOW), None);
            assert_eq!(next(&mut schedule, 15 * SECOND, NOW), pending);
            let end = NOW + 30 * MINUTE;
            assert_eq!(next(&mut schedule, MINUTE, end - 1), pending);
            assert_eq!(next(&mut schedule, MINUTE, end + MINUTE), None);

            // Another commit starts over.
            let mut pushed = pr.clone();
            pushed.head_commit = "2222222".to_owned();
            let pushed = [fixtures::project_with_pr(pushed, end)];
            let later = end + 2 * MINUTE;
            assert_eq!(schedule.next_refresh(&pushed, &[], later), pending);
        }
    }

    #[test]
    fn a_new_worktree_shows_at_once_and_its_pr_is_looked_up() {
        let mut schedule = schedule();
        read(&mut schedule, NOW);
        schedule.opened(Some("/code/shop".to_owned()));
        assert_eq!(read(&mut schedule, NOW + 1), Some(Reading::Live));
        let refresh = Refresh::Pending {
            projects: vec!["/code/shop".to_owned()],
            max_age: None,
        };
        // Its failure isn't an answer to the user.
        assert!(!refresh.is_typed());
        assert_eq!(schedule.next_refresh(&[], &[], NOW), Some(refresh));
        assert_eq!(schedule.next_refresh(&[], &[], NOW), None);

        // One that was there already changes nothing on the network.
        schedule.opened(None);
        assert_eq!(read(&mut schedule, NOW + 2), Some(Reading::Live));
        assert_eq!(schedule.next_refresh(&[], &[], NOW + MINUTE), None);
    }

    #[test]
    fn a_settled_pr_and_one_nobody_sees_are_not_hurried() {
        let mut schedule = schedule();
        let settled = [fixtures::project_with_pr(fixtures::pr(), NOW - MINUTE)];
        assert_eq!(schedule.next_refresh(&settled, &[], NOW), None);

        let running = fixtures::pr_with_running_checks();
        let running = [fixtures::project_with_pr(running, NOW - MINUTE)];
        schedule.set_focused(false);
        assert_eq!(schedule.next_refresh(&running, &[], NOW), None);

        // The 30 min only start once the user is back.
        schedule.set_focused(true);
        let later = NOW + 31 * MINUTE;
        let refresh = schedule.next_refresh(&running, &[], later);
        assert!(matches!(refresh, Some(Refresh::Pending { .. })));
    }

    #[test]
    fn without_an_interval_only_the_user_refreshes() {
        let refresh = config::Refresh {
            interval: config::Interval(None),
        };
        let mut schedule = Schedule::new(&refresh);
        let running = fixtures::pr_with_running_checks();
        let running = [fixtures::project_with_pr(running, NOW - MINUTE)];
        assert_eq!(schedule.next_refresh(&running, &[], NOW), None);

        read(&mut schedule, NOW);
        let typed = Refresh::Typed { every_issue: false };
        assert_eq!(schedule.refresh_now().as_ref(), Some(&typed));
        assert_eq!(read(&mut schedule, NOW + 1), Some(Reading::Live));
        assert_eq!(schedule.refresh_now(), None);
        schedule.refresh_ended(&typed, NOW);
        assert_eq!(schedule.refresh_now(), Some(typed));
    }

    /// The Project `shop`, whose Tracker was last asked for everybody's Issues then.
    fn project_with_every_issue(tried: Option<Time>) -> [Row; 1] {
        let mut project = fixtures::project("shop", Vec::new());
        project.every_issue_refresh = Some(tried.map_or_else(Default::default, fixtures::last));
        [project]
    }

    #[test]
    fn everybodys_issues_are_fetched_every_5_min_while_they_are_shown() {
        let mut schedule = schedule();
        let never = project_with_every_issue(None);
        assert_eq!(schedule.next_refresh(&never, &[], NOW), None);

        read(&mut schedule, NOW);
        schedule.show_every_issue(true);
        assert_eq!(read(&mut schedule, NOW + 1), Some(Reading::Cached));
        let refresh = |max_age| Refresh::EveryIssue {
            projects: vec!["/code/shop".to_owned()],
            max_age,
        };
        // The first time it waits for its turn, because the user asked for it.
        let first = refresh(None);
        assert!(first.is_typed());
        let next = schedule.next_refresh(&never, &[], NOW);
        assert_eq!(next.as_ref(), Some(&first));
        // One at a time.
        assert_eq!(schedule.next_refresh(&never, &[], NOW + MINUTE), None);
        schedule.refresh_ended(&first, NOW + MINUTE);

        let fetched = project_with_every_issue(Some(NOW));
        let later = NOW + 5 * MINUTE;
        assert_eq!(schedule.next_refresh(&fetched, &[], later - 1), None);
        let again = refresh(Some(5 * MINUTE));
        assert!(!again.is_typed());
        assert_eq!(schedule.next_refresh(&fetched, &[], later), Some(again));

        schedule.show_every_issue(false);
        let later = later + 60 * MINUTE;
        assert_eq!(schedule.next_refresh(&fetched, &[], later), None);
    }

    #[test]
    fn without_an_interval_everybodys_issues_are_fetched_when_the_user_shows_them() {
        let refresh = config::Refresh {
            interval: config::Interval(None),
        };
        let mut schedule = Schedule::new(&refresh);
        let never = project_with_every_issue(None);
        schedule.show_every_issue(true);
        let refresh = schedule.next_refresh(&never, &[], NOW).unwrap();
        assert!(matches!(refresh, Refresh::EveryIssue { max_age: None, .. }));
        schedule.refresh_ended(&refresh, NOW);

        let later = NOW + 60 * MINUTE;
        assert_eq!(schedule.next_refresh(&never, &[], later), None);
        // Then only with everything else.
        let typed = Refresh::Typed { every_issue: true };
        assert_eq!(schedule.refresh_now(), Some(typed));
    }
}

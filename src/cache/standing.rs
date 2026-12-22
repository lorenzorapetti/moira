//! What the refreshes of a source so far say about when to ask it again. It is in
//! the cache, so that every process respects it.

use serde::{Deserialize, Serialize};

use crate::cache::LastRefresh;
use crate::clock::Time;
use crate::error::{Error, Kind};
use crate::http::{self, Budget};

const MINUTE: Time = 60 * 1000;
/// The longest wait before an unreachable source is tried again.
const LONGEST: Time = 10 * MINUTE;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Standing {
    /// Why the last refresh failed, if the source itself did.
    trouble: Option<Trouble>,
    /// While little is left of an hourly budget.
    low_budget: Option<Wait>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Trouble {
    /// Nobody may ask before the wait is over.
    RateLimited { wait: Wait },
    Unreachable {
        wait: Wait,
        /// How many refreshes in a row failed like this.
        times: u32,
    },
    /// Only the user can tell when it is worth trying again.
    TokenRejected,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Wait {
    since: Time,
    until: Time,
}

/// What came of asking a source in one refresh.
pub struct Outcome {
    /// Why the source itself failed, and not only what moira asked it for.
    pub failure: Option<Error>,
    /// None if it didn't say.
    pub budget: Option<Budget>,
}

impl Wait {
    fn new(now: Time, time: Time) -> Self {
        Self {
            since: now,
            until: now.saturating_add(time),
        }
    }

    /// How much longer it lasts. One that begins in the future comes from a clock
    /// that was wrong.
    fn left(self, now: Time) -> Option<Time> {
        (self.since <= now && now < self.until).then(|| self.until - now)
    }
}

impl Standing {
    /// The standing after another refresh.
    pub fn after(&self, outcome: &Outcome, now: Time) -> Self {
        let trouble = outcome.failure.as_ref().map(|error| match error.kind {
            Kind::RateLimited => {
                let told = error.retry_after.map(|wait| wait.as_millis());
                let told = told.map(|wait| Time::try_from(wait).unwrap_or(Time::MAX));
                Trouble::RateLimited {
                    wait: Wait::new(now, told.unwrap_or(MINUTE)),
                }
            }
            Kind::Auth => Trouble::TokenRejected,
            _ => {
                let before = match self.trouble {
                    Some(Trouble::Unreachable { times, .. }) => times,
                    _ => 0,
                };
                // 1, 2, 4 and 8 minutes, and then always the longest.
                let wait = MINUTE << before.min(4);
                Trouble::Unreachable {
                    wait: Wait::new(now, wait.min(LONGEST)),
                    times: before.saturating_add(1),
                }
            }
        });
        let low_budget = match &outcome.budget {
            Some(budget) => budget.low_until.map(|until| Wait { since: now, until }),
            None => self.low_budget,
        };
        Self {
            trouble,
            low_budget,
        }
    }

    /// Why nobody may ask the source for anything now. `service` is its name for
    /// people.
    pub fn refusal(&self, service: &str, now: Time) -> Option<Error> {
        let left = self.rate_limit_left(now)?;
        Some(http::rate_limited(service, Some(left.div_ceil(1000))))
    }

    /// For how long the source wants no requests at all.
    fn rate_limit_left(&self, now: Time) -> Option<Time> {
        match self.trouble {
            Some(Trouble::RateLimited { wait }) => wait.left(now),
            _ => None,
        }
    }

    /// For how long automatic refreshes leave the rest of the budget to others.
    pub fn low_budget_left(&self, now: Time) -> Option<Time> {
        self.low_budget?.left(now)
    }

    /// Whether an automatic refresh should fetch a Project whose last refresh was
    /// this one, if any. `max_age` is how old what it fetched may be.
    pub fn is_due(&self, last: Option<&LastRefresh>, max_age: Time, now: Time) -> bool {
        if self.low_budget_left(now).is_some() {
            return false;
        }
        let retry_at = match self.trouble {
            Some(Trouble::TokenRejected) => return false,
            Some(Trouble::RateLimited { wait } | Trouble::Unreachable { wait, .. }) => {
                if wait.left(now).is_some() {
                    return false;
                }
                Some(wait.until)
            }
            None => None,
        };
        // What fails for another reason isn't tried more often than the rest.
        let Some(tried) = last.and_then(|last| last.tried.max(last.at)) else {
            return true;
        };
        let is_old = now.checked_sub(tried).is_none_or(|age| age >= max_age);
        is_old || retry_at.is_some_and(|retry_at| tried < retry_at)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const NOW: Time = 1_000 * MINUTE;

    fn failed(kind: Kind) -> Outcome {
        Outcome {
            failure: Some(Error::new(kind, "")),
            budget: None,
        }
    }

    fn succeeded(low_until: Option<Time>) -> Outcome {
        Outcome {
            failure: None,
            budget: Some(Budget { low_until }),
        }
    }

    /// A Project last tried at this time.
    fn tried(at: Time) -> LastRefresh {
        LastRefresh {
            tried: Some(at),
            ..LastRefresh::default()
        }
    }

    fn is_due(standing: &Standing, last: Time, now: Time) -> bool {
        standing.is_due(Some(&tried(last)), MINUTE, now)
    }

    #[test]
    fn what_is_old_or_was_never_fetched_is_due() {
        let standing = Standing::default();
        assert!(standing.is_due(None, MINUTE, NOW));
        assert!(!is_due(&standing, NOW - MINUTE + 1, NOW));
        assert!(is_due(&standing, NOW - MINUTE, NOW));
        // From a clock that was wrong.
        assert!(is_due(&standing, NOW + 1, NOW));
    }

    #[test]
    fn an_unreachable_source_is_tried_less_and_less_often() {
        let mut standing = Standing::default();
        let mut now = NOW;
        for minutes in [1, 2, 4, 8, 10, 10] {
            standing = standing.after(&failed(Kind::Unavailable), now);
            let retry = now + minutes * MINUTE;
            assert!(!is_due(&standing, now, retry - 1), "{minutes}");
            // Also with an interval that is longer than the wait.
            assert!(standing.is_due(Some(&tried(now)), 60 * MINUTE, retry));
            // Another Project was tried since then.
            assert!(!is_due(&standing, retry, retry));
            now = retry;
        }
        // A success starts over.
        standing = standing.after(&succeeded(None), now);
        standing = standing.after(&failed(Kind::Unavailable), now);
        assert!(is_due(&standing, now, now + MINUTE));
    }

    #[test]
    fn a_rate_limit_lasts_as_long_as_the_source_says() {
        let mut outcome = failed(Kind::RateLimited);
        outcome.failure.as_mut().unwrap().retry_after = Some(Duration::from_secs(300));
        let standing = Standing::default().after(&outcome, NOW);

        assert_eq!(standing.rate_limit_left(NOW + MINUTE), Some(4 * MINUTE));
        assert!(!is_due(&standing, NOW, NOW + 5 * MINUTE - 1));
        assert_eq!(standing.rate_limit_left(NOW + 5 * MINUTE), None);
        assert!(is_due(&standing, NOW, NOW + 5 * MINUTE));
        // The clock was wrong when it was saved.
        assert_eq!(standing.rate_limit_left(NOW - 1), None);

        let standing = Standing::default().after(&failed(Kind::RateLimited), NOW);
        assert_eq!(standing.rate_limit_left(NOW), Some(MINUTE));
    }

    #[test]
    fn a_rejected_token_is_never_tried_again_by_itself() {
        let standing = Standing::default().after(&failed(Kind::Auth), NOW);
        assert!(!is_due(&standing, NOW, NOW + 10_000 * MINUTE));
        assert_eq!(standing.rate_limit_left(NOW), None);

        let standing = standing.after(&succeeded(None), NOW);
        assert!(is_due(&standing, NOW, NOW + MINUTE));
    }

    #[test]
    fn a_low_budget_is_left_alone_until_it_resets() {
        let reset = NOW + 30 * MINUTE;
        let low = Standing::default().after(&succeeded(Some(reset)), NOW);
        assert!(!is_due(&low, NOW, reset - 1));
        assert!(is_due(&low, NOW, reset));

        // An unreachable source says nothing about its budget.
        let unreachable = low.after(&failed(Kind::Unavailable), NOW);
        assert!(!is_due(&unreachable, NOW, reset - 1));
        // Another token can have more left.
        let enough = low.after(&succeeded(None), NOW);
        assert!(is_due(&enough, NOW, NOW + MINUTE));
    }
}

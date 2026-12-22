//! One refresh's turn with a source: only one process asks it at a time.

use std::time::{Duration, Instant};

use crate::cache::standing::{Outcome, Standing};
use crate::cache::{LastRefresh, NetworkFile, RefreshLock};
use crate::clock::{self, Time};
use crate::error::{Error, Kind};
use crate::http::{self, Limit};

/// How long one refresh may ask a source.
const TIME: Duration = Duration::from_secs(60);
/// How long to wait for another one. Before it asks, it also reads the token and
/// the Worktrees.
const PATIENCE: Duration = Duration::from_secs(75);

/// What a refresh is for.
#[derive(Clone, Copy)]
pub enum Trigger {
    /// The user wants everything as it is at this time or later.
    Typed { at: Time },
    /// Only what is at least this old, in milliseconds, and only from sources
    /// that nobody else asks and that can take it.
    Automatic { max_age: Time },
}

pub struct Turn<'a> {
    file: &'a NetworkFile,
    /// Held until the end of the turn.
    _lock: RefreshLock,
    trigger: Trigger,
    began: Time,
    standing: Standing,
    /// Why the source may not be asked for anything now.
    pub refusal: Option<Error>,
    /// How long it may be asked.
    pub limit: Limit,
}

impl<'a> Turn<'a> {
    /// Waits for the turn if the user asked for the refresh. Otherwise it is None
    /// if another process has it. `service` is the source for people.
    pub fn take(
        trigger: Trigger,
        file: &'a NetworkFile,
        service: &str,
    ) -> Result<Option<Self>, Error> {
        let patience = match trigger {
            Trigger::Typed { .. } => PATIENCE,
            Trigger::Automatic { .. } => Duration::ZERO,
        };
        let lock = match (file.lock_refresh(patience), trigger) {
            (Some(lock), _) => lock,
            (None, Trigger::Automatic { .. }) => return Ok(None),
            (None, Trigger::Typed { .. }) => {
                let time = patience.as_secs();
                let message = format!("another moira kept asking {service} for {time} s");
                return Err(Error::new(Kind::Unavailable, message));
            }
        };
        // Only now, since the other process can have changed it.
        let standing = file.standing();
        let began = clock::now();
        let wait = standing.rate_limit(began);
        let refusal = wait.map(|wait| http::rate_limited(service, Some(wait.div_ceil(1000))));
        Ok(Some(Self {
            file,
            _lock: lock,
            trigger,
            began,
            standing,
            refusal,
            limit: Limit {
                until: Instant::now() + TIME,
                // It would keep the turn from others.
                waits: false,
            },
        }))
    }

    /// Whether this refresh is about a Project whose last one was this.
    pub fn is_for(&self, last: Option<&LastRefresh>) -> bool {
        match self.trigger {
            Trigger::Typed { .. } => true,
            Trigger::Automatic { max_age } => self.standing.is_due(last, max_age, self.began),
        }
    }

    /// Whether another process fetched all of this since the user asked for it.
    pub fn was_done(&self, last: Option<&LastRefresh>) -> bool {
        let Trigger::Typed { at: asked } = self.trigger else {
            return false;
        };
        last.is_some_and(|last| {
            let is_new = last.at.is_some_and(|at| asked <= at && at <= self.began);
            is_new && last.error.is_none()
        })
    }

    /// Ends the turn, and saves how the source is doing if it was asked.
    pub fn end(self, outcome: Option<&Outcome>) {
        if let Some(outcome) = outcome {
            self.file.record(outcome);
        }
    }
}

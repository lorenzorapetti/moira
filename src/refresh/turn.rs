//! One refresh's turn with a source: only one process asks it at a time.

use std::time::{Duration, Instant};

use crate::cache::standing::{Outcome, Standing};
use crate::cache::{LastRefresh, NetworkFile, RefreshLock, SourceId};
use crate::clock::{self, Time};
use crate::error::{Error, Kind};
use crate::http::Limit;
use crate::token::Token;

/// How long one refresh may ask a source.
const TIME: Duration = Duration::from_secs(60);
/// How long to wait for others, of which several can be in line. Only one that hangs
/// takes longer.
const PATIENCE: Duration = Duration::from_secs(5 * 60);

/// What a refresh is for.
#[derive(Clone, Copy)]
pub enum Trigger<'a> {
    /// The user wants everything as it is at this time or later.
    Typed { at: Time },
    /// Only what is at least this old, in milliseconds, and only from sources
    /// that nobody else asks and that can take it.
    Automatic {
        max_age: Time,
        /// Only for the refreshes of the daemon.
        daemon: Option<ByDaemon<'a>>,
    },
}

/// What is different when the daemon refreshes, which it does again and again.
#[derive(Clone, Copy)]
pub struct ByDaemon<'a> {
    /// When it started. A token rejected before that gets one more try.
    pub started: Time,
    /// The sources to leave alone for now, whatever the cache says.
    pub resting: &'a [SourceId],
}

impl<'a> Trigger<'a> {
    fn daemon(self) -> Option<ByDaemon<'a>> {
        match self {
            Self::Typed { .. } => None,
            Self::Automatic { daemon, .. } => daemon,
        }
    }

    /// Why the daemon has to leave out a source without saving anything. It can lack
    /// a token that the user's shell has. Others save that there is none, and read
    /// the token only when they need it.
    pub fn missing_token<'t>(
        self,
        token: impl FnOnce() -> Result<&'t Token, &'t str>,
    ) -> Option<Error> {
        self.daemon()?;
        token().err().map(|reason| Error::new(Kind::Auth, reason))
    }
}

pub struct Turn<'a> {
    file: &'a NetworkFile,
    /// Held until the end of the turn.
    _lock: RefreshLock,
    trigger: Trigger<'a>,
    began: Time,
    standing: Standing,
    /// Why the source may not be asked for anything now.
    pub refusal: Option<Error>,
    /// How long it may be asked.
    pub limit: Limit,
}

impl<'a> Turn<'a> {
    /// Waits for the turn if the user asked for the refresh. Otherwise it is None
    /// if another process has it, or if the daemon leaves the source alone.
    pub fn take(
        trigger: Trigger<'a>,
        file: &'a NetworkFile,
        source: &SourceId,
    ) -> Result<Option<Self>, Error> {
        let daemon = trigger.daemon();
        if daemon.is_some_and(|daemon| daemon.resting.contains(source)) {
            return Ok(None);
        }
        let service = source.kind.name();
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
        let refusal = standing.refusal(service, began);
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

    /// Keeps the Projects this refresh is about. Those whose data is the oldest come
    /// first, so that everyone has a chance if the time isn't enough for all.
    pub fn choose<T>(&self, projects: &mut Vec<T>, last: impl Fn(&T) -> Option<&LastRefresh>) {
        projects.retain(|project| self.is_for(last(project)));
        projects.sort_by_key(|project| last(project).and_then(|last| last.at));
    }

    /// Whether this refresh is about a Project whose last one was this.
    fn is_for(&self, last: Option<&LastRefresh>) -> bool {
        match self.trigger {
            Trigger::Typed { .. } => true,
            Trigger::Automatic { max_age, daemon } => {
                let started = daemon.map(|daemon| daemon.started);
                self.standing.is_due(last, max_age, started, self.began)
            }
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

    /// Whether this error says something about the source. After it answered, one
    /// at the end of the time only means that there was too much to ask for.
    pub fn is_trouble(&self, error: &Error, has_answered: bool) -> bool {
        let is_over = Instant::now() >= self.limit.until;
        !(has_answered && is_over && error.kind == Kind::Unavailable)
    }

    /// Ends the turn, and saves how the source is doing if it was asked.
    pub fn end(self, outcome: Option<&Outcome>) {
        if let Some(outcome) = outcome {
            self.file.record(outcome);
        }
    }
}

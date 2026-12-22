//! One refresh's turn with a source: only one process asks it at a time.

use std::time::{Duration, Instant};

use crate::cache::standing::{Outcome, Standing};
use crate::cache::{LastRefresh, NetworkFile, RefreshLock, SourceId, SourceKind};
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

/// Why the daemon leaves out a source, without saving anything.
pub enum LeftOut {
    NothingToDo,
    /// It can lack one that the user's shell has.
    NoToken(Error),
}

impl Trigger<'_> {
    /// Whether the daemon leaves out this source. It finds out before its turn, since
    /// it looks again and again, a token can take a while, and an automatic refresh
    /// of another process doesn't wait for the turn. Others find out during theirs,
    /// and save that there is no token.
    pub fn leaves_out<'t>(
        self,
        source: &SourceId,
        is_due: impl FnOnce() -> bool,
        token: impl FnOnce() -> Result<&'t Token, &'t str>,
    ) -> Option<LeftOut> {
        let Self::Automatic {
            daemon: Some(daemon),
            ..
        } = self
        else {
            return None;
        };
        if daemon.resting.contains(source) || !is_due() {
            return Some(LeftOut::NothingToDo);
        }
        let reason = token().err()?;
        Some(LeftOut::NoToken(Error::new(Kind::Auth, reason)))
    }

    /// Keeps the Projects this refresh is about, as the source is doing now. Those
    /// whose data is the oldest come first, so that everyone has a chance if the time
    /// isn't enough for all.
    pub fn choose<'l, T>(
        self,
        standing: &Standing,
        projects: &mut Vec<T>,
        last: impl Fn(&T) -> Option<&'l LastRefresh>,
    ) {
        if let Self::Automatic { max_age, daemon } = self {
            let started = daemon.map(|daemon| daemon.started);
            let now = clock::now();
            projects.retain(|project| standing.is_due(last(project), max_age, started, now));
        }
        projects.sort_by_key(|project| last(project).and_then(|last| last.at));
    }
}

pub struct Turn<'a> {
    file: &'a NetworkFile,
    /// Held until the end of the turn.
    _lock: RefreshLock,
    trigger: Trigger<'a>,
    began: Time,
    /// Why the source may not be asked for anything now.
    pub refusal: Option<Error>,
    /// How long it may be asked.
    pub limit: Limit,
}

impl<'a> Turn<'a> {
    /// Waits for the turn if the user asked for the refresh. Otherwise it is None
    /// if another process has it.
    pub fn take(
        trigger: Trigger<'a>,
        file: &'a NetworkFile,
        kind: SourceKind,
    ) -> Result<Option<Self>, Error> {
        let service = kind.name();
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
        let began = clock::now();
        let refusal = file.standing().refusal(service, began);
        Ok(Some(Self {
            file,
            _lock: lock,
            trigger,
            began,
            refusal,
            limit: Limit {
                until: Instant::now() + TIME,
                // It would keep the turn from others.
                waits: false,
            },
        }))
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

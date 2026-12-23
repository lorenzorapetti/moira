//! What rarely changes in a Tracker, kept between runs.

use serde::{Deserialize, Serialize};

use crate::clock::{self, Time};
use crate::error::{Error, Kind};

/// How long a fact is used before the Tracker is asked again.
const LAST: Time = 24 * 60 * 60 * 1000;

#[derive(Clone, Deserialize, Serialize)]
pub struct Dated<T> {
    read_at: Time,
    value: T,
}

impl<T> Dated<T> {
    pub fn new(value: T) -> Self {
        let read_at = clock::now();
        Self { read_at, value }
    }

    /// The fact, however old it is.
    pub fn value(&self) -> &T {
        &self.value
    }

    /// The fact, unless it is too old. One from the future comes from a clock
    /// that was wrong.
    pub fn fresh(&self) -> Option<&T> {
        let age = clock::now().checked_sub(self.read_at);
        age.is_some_and(|age| age < LAST).then_some(&self.value)
    }
}

/// Forgets the facts if they can be the reason for this error: the token can
/// belong to somebody else by now, or a project be gone.
pub fn forget_wrong<F: Default>(facts: &mut F, error: &Error) {
    if matches!(error.kind, Kind::Auth | Kind::NotFound) {
        *facts = F::default();
    }
}

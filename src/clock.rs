//! The time, as the cache keeps it.

use std::time::{SystemTime, UNIX_EPOCH};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Milliseconds since 1970.
pub type Time = u64;

pub fn now() -> Time {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| {
        u64::try_from(since.as_millis()).unwrap_or(Time::MAX)
    })
}

/// Reads a time as in RFC 3339, which is how the Trackers write one.
pub fn parse(text: &str) -> Option<Time> {
    let time = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    Time::try_from(time.unix_timestamp_nanos() / 1_000_000).ok()
}

//! Asking the API of a Tracker or a Forge for JSON, with the errors they share.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ureq::http::Response;
use ureq::{Agent, Body, RequestBuilder};

use crate::clock::{self, Time};
use crate::error::{Error, Kind};

/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(10);

pub struct Client {
    agent: Agent,
    /// Who answers, for messages.
    service: &'static str,
    base_url: String,
    authorization: String,
    limit: Option<Limit>,
    /// It waited for the service once already.
    has_waited: AtomicBool,
    budgets: &'static [BudgetHeaders],
    /// As of the last answer that had one.
    budget: Mutex<Option<Budget>>,
}

/// How long the requests of a client may go on.
#[derive(Clone, Copy)]
pub struct Limit {
    /// When all of them together have to be over.
    pub until: Instant,
    /// Whether to wait as told, once, if the service wants fewer requests and that
    /// is over by then.
    pub waits: bool,
}

impl Limit {
    /// This much time from now, without waiting for a service that wants fewer
    /// requests.
    pub fn within(time: Duration) -> Self {
        Self {
            until: Instant::now() + time,
            waits: false,
        }
    }
}

/// The headers about one budget of requests per hour.
pub struct BudgetHeaders {
    /// How much there is in an hour.
    pub total: &'static str,
    pub remaining: &'static str,
    /// The time since 1970, in seconds or milliseconds.
    pub reset: &'static str,
    /// Whether it counts how much work the requests are, so that one can need more
    /// than what is left.
    pub is_of_work: bool,
}

/// What a service says is left of its hourly budgets.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    /// When the budget starts again, if less than a tenth of it is left.
    pub low_until: Option<Time>,
}

const HOUR: Time = 60 * 60 * 1000;

/// What the headers of one answer say about the budgets.
struct BudgetReading {
    budget: Budget,
    /// When there are requests again, if none are left.
    used_up_until: Option<Time>,
    /// The same if there can be too little left for a request.
    low_work_until: Option<Time>,
}

impl BudgetReading {
    /// `number` reads a header. None without any about a budget.
    fn new(
        budgets: &[BudgetHeaders],
        number: impl Fn(&str) -> Option<u64>,
        now: Time,
    ) -> Option<Self> {
        let mut reading = None;
        for names in budgets {
            let (Some(remaining), Some(reset)) = (number(names.remaining), number(names.reset))
            else {
                continue;
            };
            let reading = reading.get_or_insert(Self {
                budget: Budget { low_until: None },
                used_up_until: None,
                low_work_until: None,
            });
            // Linear has documented both units. In seconds, this is far in the future.
            let is_in_seconds = reset < 100_000_000_000;
            let reset = if is_in_seconds { reset * 1000 } else { reset };
            if remaining == 0 {
                reading.used_up_until = reading.used_up_until.max(Some(reset));
            }
            let total = number(names.total).unwrap_or_default();
            if remaining == 0 || remaining.saturating_mul(10) < total {
                let until = Some(reset.min(now + HOUR));
                reading.budget.low_until = reading.budget.low_until.max(until);
                if names.is_of_work {
                    reading.low_work_until = reading.low_work_until.max(until);
                }
            }
        }
        reading
    }
}

/// How much of the time has to be left for the request after a wait.
pub const TIME_TO_ANSWER: Duration = Duration::from_secs(1);

/// Why a service didn't do what it was asked for.
#[derive(Clone, Copy)]
pub enum Reason {
    BadToken,
    /// The token is fine, but not for this.
    NoAccess,
    /// The token can't do anything of this kind.
    MissingScope,
    Missing,
    Conflict,
    TooManyRequests,
    /// It read the change and can't make it, such as to a state that is gone.
    BadChange,
    /// Another HTTP status.
    Status(u16),
    /// The service only says so in words.
    Unknown,
}

impl Reason {
    fn of_answer(answer: &Answer, detail: &str, is_change: bool) -> Self {
        match answer.status {
            401 => Self::BadToken,
            // GitHub's answer to too many requests.
            403 if answer.retry_after.is_some() || is_rate_limit(detail) => Self::TooManyRequests,
            403 => Self::NoAccess,
            404 => Self::Missing,
            409 => Self::Conflict,
            429 => Self::TooManyRequests,
            422 if is_change => Self::BadChange,
            status => Self::Status(status),
        }
    }
}

/// Whether GitHub's words are about too many requests. Some of its limits have no
/// other sign.
pub fn is_rate_limit(message: &str) -> bool {
    message.contains("rate limit")
}

/// The error of a service that wants no requests for this many seconds, if it said
/// how many.
pub fn rate_limited(service: &str, seconds: Option<u64>) -> Error {
    let time = seconds.map_or("a while".to_owned(), |seconds| format!("{seconds} s"));
    let message = format!("{service} allows no more requests for {time}");
    Error {
        retry_after: seconds.map(Duration::from_secs),
        ..Error::new(Kind::RateLimited, message)
    }
}

/// What a service sent back, whatever it says.
struct Answer {
    status: u16,
    /// How many seconds to wait before the next request, if it says so.
    retry_after: Option<u64>,
    /// How long to wait if it wants fewer requests but doesn't say for how long.
    until_reset: Option<u64>,
    body: Vec<u8>,
}

/// The part of an error moira shows.
#[derive(Deserialize)]
struct Problem {
    /// As in RFC 9457, or else as GitHub calls it.
    #[serde(alias = "message")]
    detail: String,
}

/// What to ask a GraphQL API.
pub struct Query<'a> {
    /// The one in the text.
    pub name: &'static str,
    pub text: &'a str,
    /// Whether it is a mutation.
    pub is_change: bool,
}

/// A query as it is sent.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Operation<'a> {
    operation_name: &'a str,
    query: &'a str,
    variables: Value,
}

#[derive(Deserialize)]
struct GraphqlReply {
    #[serde(default)]
    data: Value,
    /// With any of these, the data is incomplete.
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

#[derive(Deserialize)]
pub struct GraphqlError {
    pub message: String,
    /// Only GitHub has it here.
    #[serde(default, rename = "type")]
    pub error_type: Option<String>,
    /// The fields that lead to what failed.
    #[serde(default)]
    pub path: Vec<Value>,
    /// What the service adds, in its own format.
    #[serde(default)]
    pub extensions: Value,
}

/// What an error of a GraphQL API means.
pub struct Refusal {
    /// None if only the answer's HTTP status can tell.
    pub reason: Option<Reason>,
    pub detail: String,
}

impl Client {
    /// `authorization` is the whole header, with the token.
    pub fn new(
        service: &'static str,
        base_url: String,
        authorization: String,
        limit: Option<Limit>,
        budgets: &'static [BudgetHeaders],
    ) -> Self {
        let config = Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            // A redirect would lose the token. As an answer it shows that the
            // base_url is wrong.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .user_agent(concat!("moira/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: config.into(),
            service,
            base_url,
            authorization,
            limit,
            has_waited: AtomicBool::new(false),
            budgets,
            budget: Mutex::default(),
        }
    }

    /// Reads what is at this path below the base URL.
    pub fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T, Error> {
        let send = |time| {
            let request = self.agent.get(format!("{}{path}", self.base_url));
            let request = request.query_pairs(query.iter().copied());
            self.prepare(request, time).call()
        };
        self.ask(send, true, |answer| self.read(answer, false))
    }

    /// Changes what is at this path, and reads what it is now. After a wait it
    /// sends the same change again, so the service has to refuse one that is
    /// out of date.
    pub fn patch<T: DeserializeOwned>(
        &self,
        path: &str,
        change: &impl Serialize,
    ) -> Result<T, Error> {
        let change = serde_json::to_vec(change).expect("a change is JSON");
        let send = |time| {
            let request = self.agent.patch(format!("{}{path}", self.base_url));
            let request = request.header("Content-Type", "application/json");
            self.prepare(request, time).send(&change)
        };
        self.ask(send, true, |answer| self.read(answer, true))
    }

    /// Asks a GraphQL API, which is at the base URL itself. `explain` tells what
    /// an error means, since the answer's own status is often 200. A change is
    /// never sent again: its caller can look at `waits_out`.
    pub fn graphql<T: DeserializeOwned>(
        &self,
        query: &Query,
        variables: Value,
        explain: impl Fn(&GraphqlError) -> Refusal,
    ) -> Result<T, Error> {
        let is_change = query.is_change;
        let operation = Operation {
            operation_name: query.name,
            query: query.text,
            variables,
        };
        let body = serde_json::to_vec(&operation).expect("an operation is JSON");
        let send = |time| {
            let request = self.agent.post(&self.base_url);
            let request = request.header("Content-Type", "application/json");
            self.prepare(request, time).send(&body)
        };
        self.ask(send, !is_change, |answer| {
            let reply = serde_json::from_slice::<GraphqlReply>(&answer.body);
            let error = reply.as_ref().ok().and_then(|reply| reply.errors.first());
            if let Some(error) = error {
                let Refusal { reason, detail } = explain(error);
                let reason = reason.unwrap_or_else(|| match answer.status {
                    200 => Reason::Unknown,
                    _ => Reason::of_answer(answer, &detail, is_change),
                });
                return Err(self.refused(reason, &detail, answer));
            }
            if answer.status != 200 {
                return self.read(answer, is_change).map_err(|error| Error {
                    // What is missing is the API, and not something in it.
                    kind: match error.kind {
                        Kind::NotFound => Kind::Unavailable,
                        kind => kind,
                    },
                    ..error
                });
            }
            let data = reply.and_then(|reply| serde_json::from_value(reply.data));
            data.map_err(|error| self.unreadable(&error))
        })
    }

    /// Waits as long as the service wanted in this error, if it did, that is
    /// over in time and moira hasn't waited before. Returns whether it waited.
    pub fn waits_out(&self, error: &Error) -> bool {
        let Some(wait) = error.retry_after else {
            return false;
        };
        if !self.limit.is_some_and(|limit| limit.waits) {
            return false;
        }
        let needed = wait.saturating_add(TIME_TO_ANSWER);
        let fits = self.left().is_some_and(|left| needed < left);
        if !fits || self.has_waited.swap(true, Ordering::Relaxed) {
            return false;
        }
        thread::sleep(wait);
        true
    }

    /// Adds what every request needs.
    fn prepare<B>(&self, request: RequestBuilder<B>, time: Duration) -> RequestBuilder<B> {
        request
            .header("Authorization", &self.authorization)
            .config()
            .timeout_global(Some(time))
            .build()
    }

    /// Sends a request, which may take as long as `send` is told, and reads its
    /// answer. `can_repeat` is whether to send it again after a wait.
    fn ask<T>(
        &self,
        send: impl Fn(Duration) -> Result<Response<Body>, ureq::Error>,
        can_repeat: bool,
        read: impl Fn(&Answer) -> Result<T, Error>,
    ) -> Result<T, Error> {
        loop {
            match read(&self.ask_once(&send)?) {
                Err(error) if can_repeat && self.waits_out(&error) => {}
                answer => return answer,
            }
        }
    }

    /// What the service last said about its budgets, if it did.
    pub fn budget(&self) -> Option<Budget> {
        *self.budget.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The time left for all requests together, if it is limited.
    fn left(&self) -> Option<Duration> {
        let until = self.limit?.until;
        Some(until.saturating_duration_since(Instant::now()))
    }

    fn ask_once(
        &self,
        send: impl Fn(Duration) -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Answer, Error> {
        let service = self.service;
        let unreachable = |error: ureq::Error| {
            let message = format!("can't reach {service}: {error}");
            Error::new(Kind::Unavailable, message)
        };
        let time = self.left().map_or(TIMEOUT, |left| left.min(TIMEOUT));
        if time.is_zero() {
            let message = format!("{service} took too long to answer");
            return Err(Error::new(Kind::Unavailable, message));
        }
        let mut response = send(time).map_err(unreachable)?;
        let number = |name: &str| -> Option<u64> {
            let value = response.headers().get(name)?;
            value.to_str().ok()?.parse().ok()
        };
        let now = clock::now();
        let reading = BudgetReading::new(self.budgets, number, now);
        if let Some(reading) = &reading {
            let mut budget = self.budget.lock().unwrap_or_else(PoisonError::into_inner);
            *budget = Some(reading.budget);
        }
        let seconds_until = |time: Time| time.saturating_sub(now).div_ceil(1000);
        let used_up_until = reading.as_ref().and_then(|reading| reading.used_up_until);
        let low_work_until = reading.and_then(|reading| reading.low_work_until);
        let retry_after = number("Retry-After").or(used_up_until.map(seconds_until));
        Ok(Answer {
            status: response.status().as_u16(),
            retry_after,
            until_reset: low_work_until.map(seconds_until),
            body: response.body_mut().read_to_vec().map_err(unreachable)?,
        })
    }

    /// Reads the answer of a REST API.
    fn read<T: DeserializeOwned>(&self, answer: &Answer, is_change: bool) -> Result<T, Error> {
        if answer.status == 200 {
            let read = serde_json::from_slice(&answer.body);
            return read.map_err(|error| self.unreadable(&error));
        }
        let detail = serde_json::from_slice(&answer.body).map_or_else(
            |_| format!("is its base_url right? ({})", self.base_url),
            |problem: Problem| problem.detail,
        );
        let reason = Reason::of_answer(answer, &detail, is_change);
        Err(self.refused(reason, &detail, answer))
    }

    fn unreadable(&self, error: &serde_json::Error) -> Error {
        let message = format!("can't read the answer of {}: {error}", self.service);
        Error::new(Kind::Unavailable, message)
    }

    /// The error for a request the service refused.
    fn refused(&self, reason: Reason, detail: &str, answer: &Answer) -> Error {
        let service = self.service;
        let (kind, message) = match reason {
            Reason::BadToken => (
                Kind::Auth,
                format!("{service} rejected the token: {detail}"),
            ),
            Reason::NoAccess | Reason::MissingScope => (
                Kind::Auth,
                format!("{service} doesn't let the token do this: {detail}"),
            ),
            Reason::Missing => (Kind::NotFound, format!("{service} answered 404: {detail}")),
            Reason::Conflict => (
                Kind::Conflict,
                format!("{service} had a conflict: {detail}"),
            ),
            Reason::TooManyRequests => {
                return rate_limited(service, answer.retry_after.or(answer.until_reset));
            }
            Reason::BadChange => (
                Kind::Conflict,
                format!("{service} rejected the change: {detail}"),
            ),
            Reason::Status(status) => (
                Kind::Unavailable,
                format!("{service} answered {status}: {detail}"),
            ),
            Reason::Unknown => (Kind::Unavailable, format!("{service} failed: {detail}")),
        };
        Error {
            only_here: matches!(reason, Reason::NoAccess),
            ..Error::new(kind, message)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn all_requests_together_have_to_be_over_in_time() {
        // It takes requests but never answers.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", silent.local_addr().unwrap());
        let start = Instant::now();
        let limit = Limit {
            until: start + Duration::from_millis(300),
            waits: false,
        };
        let client = Client::new("Silence", url, String::new(), Some(limit), &[]);

        for message in ["can't reach Silence: ", "Silence took too long to answer"] {
            let answer: Result<Value, Error> = client.get("/", &[]);
            let error = answer.unwrap_err();
            assert_eq!(error.kind, Kind::Unavailable);
            assert!(error.message.starts_with(message), "{}", error.message);
        }

        let took = start.elapsed();
        assert!(took >= Duration::from_millis(300), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }
}

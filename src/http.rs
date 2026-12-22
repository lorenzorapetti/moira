//! Asking the API of a Tracker or a Forge for JSON, with the errors they share.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use ureq::http::Response;
use ureq::{Agent, Body, RequestBuilder};

use crate::error::{Error, Kind};
use crate::token::Token;

/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(10);

pub struct Client {
    agent: Agent,
    /// Who answers, for messages.
    service: &'static str,
    base_url: String,
    authorization: String,
    /// When all requests together have to be over.
    until: Option<Instant>,
    /// It waited for the service once already.
    has_waited: AtomicBool,
}

/// How much of the time has to be left for the request after a wait.
const TIME_TO_ANSWER: Duration = Duration::from_secs(1);

/// Why a request failed.
struct Failure {
    error: Error,
    /// How long the service wants moira to wait, if it wants fewer requests.
    wait: Option<Duration>,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self { error, wait: None }
    }
}

/// The part of an RFC 9457 error moira shows.
#[derive(Deserialize)]
struct Problem {
    detail: String,
}

impl Client {
    /// With `until`, no request goes on for longer, and if the service wants
    /// fewer requests, moira waits as told, once, if that is over by then.
    pub fn new(
        service: &'static str,
        base_url: String,
        token: &Token,
        until: Option<Instant>,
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
            authorization: format!("Bearer {}", token.secret()),
            until,
            has_waited: AtomicBool::new(false),
        }
    }

    /// Reads what is at this path below the base URL.
    pub fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T, Error> {
        self.ask(false, |time| {
            let request = self.agent.get(format!("{}{path}", self.base_url));
            let request = request.query_pairs(query.iter().copied());
            self.prepare(request, time).call()
        })
    }

    /// Changes what is at this path, and reads what it is now.
    pub fn patch<T: DeserializeOwned>(
        &self,
        path: &str,
        change: &impl Serialize,
    ) -> Result<T, Error> {
        let change = serde_json::to_vec(change).expect("a change is JSON");
        self.ask(true, |time| {
            let request = self.agent.patch(format!("{}{path}", self.base_url));
            let request = request.header("Content-Type", "application/json");
            self.prepare(request, time).send(&change)
        })
    }

    /// Adds what every request needs.
    fn prepare<B>(&self, request: RequestBuilder<B>, time: Duration) -> RequestBuilder<B> {
        request
            .header("Authorization", &self.authorization)
            .config()
            .timeout_global(Some(time))
            .build()
    }

    /// Sends a request, which may take as long as `send` is told.
    fn ask<T: DeserializeOwned>(
        &self,
        is_change: bool,
        send: impl Fn(Duration) -> Result<Response<Body>, ureq::Error>,
    ) -> Result<T, Error> {
        loop {
            let Failure { error, wait } = match self.ask_once(is_change, &send) {
                Ok(answer) => return Ok(answer),
                Err(failure) => failure,
            };
            let fits = |wait: &Duration| {
                let left = self.left();
                left.is_some_and(|left| *wait + TIME_TO_ANSWER < left)
            };
            match wait.filter(fits) {
                Some(wait) if !self.has_waited.swap(true, Ordering::Relaxed) => thread::sleep(wait),
                _ => return Err(error),
            }
        }
    }

    /// The time left for all requests together, if it is limited.
    fn left(&self) -> Option<Duration> {
        let until = self.until?;
        Some(until.saturating_duration_since(Instant::now()))
    }

    fn ask_once<T: DeserializeOwned>(
        &self,
        is_change: bool,
        send: impl Fn(Duration) -> Result<Response<Body>, ureq::Error>,
    ) -> Result<T, Failure> {
        let service = self.service;
        let unreachable = |error: ureq::Error| {
            let message = format!("can't reach {service}: {error}");
            Error::new(Kind::Unavailable, message)
        };
        let time = self.left().map_or(TIMEOUT, |left| left.min(TIMEOUT));
        if time.is_zero() {
            let message = format!("{service} took too long to answer");
            return Err(Error::new(Kind::Unavailable, message).into());
        }
        let mut response = send(time).map_err(unreachable)?;
        let status = response.status().as_u16();
        let wait = response.headers().get("Retry-After");
        let wait = wait.and_then(|wait| wait.to_str().ok()?.parse::<u64>().ok());
        let body = response.body_mut().read_to_vec().map_err(unreachable)?;
        if status == 200 {
            return serde_json::from_slice(&body).map_err(|error| {
                let message = format!("can't read the answer of {service}: {error}");
                Error::new(Kind::Unavailable, message).into()
            });
        }
        let detail = serde_json::from_slice(&body).map_or_else(
            |_| format!("is its base_url right? ({})", self.base_url),
            |problem: Problem| problem.detail,
        );
        let (kind, message) = match status {
            401 => (
                Kind::Auth,
                format!("{service} rejected the token: {detail}"),
            ),
            403 => (
                Kind::Auth,
                format!("{service} doesn't let the token do this: {detail}"),
            ),
            404 => (Kind::NotFound, format!("{service} answered 404: {detail}")),
            409 => (
                Kind::Conflict,
                format!("{service} had a conflict: {detail}"),
            ),
            429 => {
                let time = wait.map_or_else(|| "a while".to_owned(), |wait| format!("{wait} s"));
                let message = format!("{service} allows no more requests for {time}");
                return Err(Failure {
                    error: Error::new(Kind::RateLimited, message),
                    wait: wait.map(Duration::from_secs),
                });
            }
            // It read the change and can't make it, such as to a state that is gone.
            422 if is_change => (
                Kind::Conflict,
                format!("{service} rejected the change: {detail}"),
            ),
            _ => (
                Kind::Unavailable,
                format!("{service} answered {status}: {detail}"),
            ),
        };
        Err(Error::new(kind, message).into())
    }
}

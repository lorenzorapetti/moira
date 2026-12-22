//! Reading JSON from the API of a Tracker or a Forge, with the errors they share.

use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::Agent;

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
}

/// The part of an RFC 9457 error moira shows.
#[derive(Deserialize)]
struct Problem {
    detail: String,
}

impl Client {
    pub fn new(service: &'static str, base_url: String, token: &Token) -> Self {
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
        }
    }

    /// Reads what is at this path below the base URL.
    pub fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T, Error> {
        let service = self.service;
        let unreachable = |error: ureq::Error| {
            let message = format!("can't reach {service}: {error}");
            Error::new(Kind::Unavailable, message)
        };
        let mut response = self
            .agent
            .get(format!("{}{path}", self.base_url))
            .query_pairs(query.iter().copied())
            .header("Authorization", &self.authorization)
            .call()
            .map_err(unreachable)?;
        let status = response.status().as_u16();
        let wait = response.headers().get("Retry-After");
        let wait = wait.and_then(|wait| wait.to_str().ok()?.parse::<u64>().ok());
        let body = response.body_mut().read_to_vec().map_err(unreachable)?;
        if status == 200 {
            return serde_json::from_slice(&body).map_err(|error| {
                let message = format!("can't read the answer of {service}: {error}");
                Error::new(Kind::Unavailable, message)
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
                (Kind::RateLimited, message)
            }
            _ => (
                Kind::Unavailable,
                format!("{service} answered {status}: {detail}"),
            ),
        };
        Err(Error::new(kind, message))
    }
}

//! What Tracker and Forge share when both are GitHub: its GraphQL API and what its
//! errors mean.

use std::cell::RefCell;

use crate::error::{Error, Kind};
use crate::forge::Repository;
use crate::http::{self, BudgetHeaders, Client, GraphqlError, Limit, Reason, Refusal};
use crate::token::Token;

pub const HOST: &str = "github.com";
/// The REST API of that host.
pub const API: &str = "https://api.github.com";

const BUDGETS: &[BudgetHeaders] = &[BudgetHeaders {
    total: "X-RateLimit-Limit",
    remaining: "X-RateLimit-Remaining",
    reset: "X-RateLimit-Reset",
    is_of_work: false,
}];

/// The GraphQL API that belongs to this REST API.
pub fn client(rest_api: &str, token: &Token, limit: Option<Limit>) -> Client {
    let origin = rest_api.trim_end_matches('/');
    // A GitHub Enterprise Server has its REST API at `/api/v3`.
    let url = match origin.strip_suffix("/v3") {
        Some(api) => format!("{api}/graphql"),
        None => format!("{origin}/graphql"),
    };
    let authorization = format!("Bearer {}", token.secret());
    Client::new("GitHub", url, authorization, limit, BUDGETS)
}

/// Reads something in a repository, about `what` unless the repository itself is
/// missing. `ask` gets what explains GitHub's errors.
pub fn read<T>(
    repository: &Repository,
    what: &str,
    ask: impl FnOnce(&dyn Fn(&GraphqlError) -> Refusal) -> Result<T, Error>,
) -> Result<T, Error> {
    let repository = format!("repository {repository}");
    // An error that names what moira asked for.
    let specific = RefCell::new(None);
    let explain = |error: &GraphqlError| {
        let what = match error.path[..] {
            [_] => &repository,
            _ => what,
        };
        let refusal = refusal(error, None);
        specific.replace(match error.error_type.as_deref() {
            _ if refusal.reason.is_some() => None,
            Some("NOT_FOUND") => Some(not_found(what)),
            // Such as an organization that wants another kind of token. The
            // token can still be fine for the next repository.
            Some("FORBIDDEN") => {
                let detail = &error.message;
                let message = format!("GitHub doesn't let the token see {what}: {detail}");
                Some(Error {
                    only_here: true,
                    ..Error::new(Kind::Auth, message)
                })
            }
            _ => None,
        });
        refusal
    };
    ask(&explain).map_err(|error| specific.take().unwrap_or(error))
}

/// What this error means, if it isn't about the token or its limits `otherwise`.
pub fn refusal(error: &GraphqlError, otherwise: Option<Reason>) -> Refusal {
    let reason = match error.error_type.as_deref() {
        Some("RATE_LIMITED" | "RATE_LIMIT") => Some(Reason::TooManyRequests),
        // The limit on many requests at once has no type.
        _ if http::is_rate_limit(&error.message) => Some(Reason::TooManyRequests),
        Some("INSUFFICIENT_SCOPES") => Some(Reason::MissingScope),
        _ => otherwise,
    };
    Refusal {
        reason,
        detail: error.message.clone(),
    }
}

pub fn not_found(what: &str) -> Error {
    Error::not_found("GitHub", what)
}

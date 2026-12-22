//! GitHub Issues, through its GraphQL API. How far along an Issue is comes from
//! its planning status, which is a public preview: an older GitHub has none, and
//! an Issue can be without one.

use std::cell::{Cell, RefCell};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{BaseUrl, StateKind, TrackerOf};
use crate::error::{Error, Kind};
use crate::forge::Repository;
use crate::http::{self, Client, GraphqlError, Query, Reason, Refusal};
use crate::start::{self, Rules, Skip, Started};
use crate::token::Token;
use crate::tracker::facts::{Dated, forget_wrong};
use crate::tracker::graphql::{Nodes, Page, pages};
use crate::tracker::{self, Issue, State, Tracker};

/// A query with planning statuses, and the same for a GitHub that doesn't know
/// them.
struct Versions {
    with_statuses: Query,
    without: Query,
}

macro_rules! issue_fields {
    ($status:literal) => {
        concat!(
            "
fragment IssueFields on Issue {
  number title url state stateReason ",
            $status,
            "
}"
        )
    };
}

/// Both versions of a query that reads what moira shows of an Issue. What is in
/// the last brackets is only in the one with planning statuses.
macro_rules! versions {
    ($name:literal, $is_change:literal, $start:literal [$statuses:literal] $end:literal) => {
        Versions {
            with_statuses: Query {
                name: $name,
                text: concat!(
                    $start,
                    $statuses,
                    $end,
                    issue_fields!("status { id name category { key state stateReason } }")
                ),
                is_change: $is_change,
            },
            without: Query {
                name: $name,
                text: concat!($start, $end, issue_fields!("")),
                is_change: $is_change,
            },
        }
    };
}

const VIEWER: Query = Query {
    name: "Viewer",
    text: "query Viewer { viewer { login } }",
    is_change: false,
};

const ISSUE: Versions = versions!(
    "Issue", false,
    "query Issue($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { issue(number: $number) { ...IssueFields } }
}" [""] ""
);

const ISSUES: Versions = versions!(
    "Issues", false,
    "query Issues($owner: String!, $name: String!, $filter: IssueFilters!, $after: String) {
  repository(owner: $owner, name: $name) {
    issues(
      filterBy: $filter, states: [OPEN, CLOSED], first: 100, after: $after
      orderBy: { field: CREATED_AT, direction: DESC }
    ) {
      nodes { ...IssueFields }
      pageInfo { hasNextPage endCursor }
    }
  }
}" [""] ""
);

/// All a Start needs to know, so that nothing has to be remembered between runs.
const ISSUE_TO_START: Versions = versions!(
    "IssueToStart", false,
    "query IssueToStart($owner: String!, $name: String!, $number: Int!) {
  viewer { id }
  repository(owner: $owner, name: $name) {
    issue(number: $number) { id assignees(first: 100) { nodes { id } } ...IssueFields }"
    ["
    planningStatuses(first: 100) { nodes { id name category { key state stateReason } } }"]
    "
  }
}"
);

const SET_STATUS: Versions = versions!(
    "SetStatus", true,
    "mutation SetStatus($issue: ID!, $status: ID!) {
  setIssueStatus(input: { issueId: $issue, statusId: $status }) { issue { ...IssueFields } }
}" [""] ""
);

const ASSIGN: Versions = versions!(
    "Assign", true,
    "mutation Assign($issue: ID!, $me: ID!) {
  addAssigneesToAssignable(input: { assignableId: $issue, assigneeIds: [$me] }) {
    assignable { assignees(first: 100) { nodes { id } } ...IssueFields }
  }
}" [""] ""
);

pub struct Github {
    client: Client,
    repository: Repository,
    facts: Mutex<Facts>,
}

/// What rarely changes, kept between runs.
#[derive(Default, Deserialize, Serialize)]
struct Facts {
    my_login: Option<Dated<String>>,
    /// Set once this GitHub turned out not to know planning statuses.
    lacks_statuses: Option<Dated<()>>,
}

#[derive(Deserialize)]
struct ViewerReply {
    viewer: Viewer,
}

#[derive(Deserialize)]
struct Viewer {
    login: String,
}

#[derive(Deserialize)]
struct WithId {
    id: String,
}

#[derive(Deserialize)]
struct RepositoryReply<T> {
    repository: T,
}

#[derive(Deserialize)]
struct OneIssue {
    issue: GithubIssue,
}

#[derive(Deserialize)]
struct ManyIssues {
    issues: Page<GithubIssue>,
}

#[derive(Deserialize)]
struct ToStartReply {
    viewer: WithId,
    repository: ToStart,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToStart {
    issue: AssignedIssue,
    /// In the order GitHub shows them.
    planning_statuses: Option<Nodes<PlanningStatus>>,
}

#[derive(Deserialize)]
struct AssignedIssue {
    #[serde(flatten)]
    issue: GithubIssue,
    assignees: Nodes<WithId>,
    /// Only asked for to change it.
    #[serde(default)]
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetStatusReply {
    set_issue_status: Moved,
}

#[derive(Deserialize)]
struct Moved {
    issue: Option<GithubIssue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssignReply {
    add_assignees_to_assignable: Assigned,
}

#[derive(Deserialize)]
struct Assigned {
    assignable: Option<AssignedIssue>,
}

/// An Issue as GitHub describes it.
#[derive(Deserialize)]
struct GithubIssue {
    number: u64,
    title: String,
    url: String,
    #[serde(flatten)]
    closing: Closing,
    status: Option<PlanningStatus>,
}

#[derive(Deserialize)]
struct PlanningStatus {
    id: String,
    name: String,
    category: Category,
}

#[derive(Deserialize)]
struct Category {
    /// Such as `started`. GitHub can add others.
    key: String,
    #[serde(flatten)]
    closing: Closing,
}

/// Whether an Issue is closed, and why.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Closing {
    /// `OPEN` or `CLOSED`.
    state: String,
    state_reason: Option<String>,
}

impl Github {
    pub fn new(
        tracker: &TrackerOf,
        token: &Token,
        facts: Option<Value>,
        until: Option<Instant>,
    ) -> Result<Self, Error> {
        let account = tracker.account;
        let repository = tracker.scope.first();
        let repository = repository
            .and_then(|repository| Repository::parse(repository.as_str()))
            .ok_or_else(|| {
                let message = format!(
                    "the Project's remote origin isn't a repository on {}, so give it a scope \
                     such as [\"owner/name\"]",
                    account.github_host()
                );
                Error::new(Kind::Config, message)
            })?;
        let origin = account.base_url.as_ref();
        let origin = origin.map_or("https://api.github.com", BaseUrl::as_str);
        let origin = origin.trim_end_matches('/');
        // A GitHub Enterprise Server has its REST API at `/api/v3`.
        let url = match origin.strip_suffix("/v3") {
            Some(api) => format!("{api}/graphql"),
            None => format!("{origin}/graphql"),
        };
        let authorization = format!("Bearer {}", token.secret());
        // Facts it can't read are only read again.
        let facts = facts.and_then(|facts| serde_json::from_value(facts).ok());
        Ok(Self {
            client: Client::new("GitHub", url, authorization, until),
            repository,
            facts: Mutex::new(facts.unwrap_or_default()),
        })
    }

    fn lock_facts(&self) -> MutexGuard<'_, Facts> {
        self.facts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn my_login(&self) -> Result<String, Error> {
        if let Some(login) = self.lock_facts().my_login.as_ref().and_then(Dated::fresh) {
            return Ok(login.clone());
        }
        let explain = |error: &GraphqlError| refusal(error, None);
        let reply: ViewerReply = self.client.graphql(&VIEWER, json!({}), explain)?;
        let login = reply.viewer.login;
        self.lock_facts().my_login = Some(Dated::new(login.clone()));
        Ok(login)
    }

    /// Asks with planning statuses, unless this GitHub doesn't know them. It
    /// checks the fields before it does anything, so asking again is safe for a
    /// change too.
    fn ask<T: DeserializeOwned>(
        &self,
        versions: &Versions,
        variables: Value,
        explain: impl Fn(&GraphqlError) -> Refusal,
    ) -> Result<T, Error> {
        let lacks_statuses = self
            .lock_facts()
            .lacks_statuses
            .as_ref()
            .and_then(Dated::fresh)
            .is_some();
        if !lacks_statuses {
            let is_unknown = Cell::new(false);
            let query = &versions.with_statuses;
            let answer = self.client.graphql(query, variables.clone(), |error| {
                is_unknown.set(error.extensions["code"] == "undefinedField");
                explain(error)
            });
            if !is_unknown.get() {
                return answer;
            }
            self.lock_facts().lacks_statuses = Some(Dated::new(()));
        }
        self.client.graphql(&versions.without, variables, explain)
    }

    /// Reads something in the repository, about `what` unless the repository
    /// itself is missing.
    fn read<T: DeserializeOwned>(
        &self,
        versions: &Versions,
        mut variables: Value,
        what: &str,
    ) -> Result<T, Error> {
        variables["owner"] = json!(self.repository.owner);
        variables["name"] = json!(self.repository.name);
        let repository = format!("repository {}", self.repository);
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
        self.ask(versions, variables, explain)
            .map_err(|error| specific.take().unwrap_or(error))
    }

    /// Reads something about one Issue.
    fn read_issue<T: DeserializeOwned>(&self, versions: &Versions, key: &str) -> Result<T, Error> {
        let what = format!("Issue {key}");
        // GitHub's numbers have 32 bits.
        let number: i32 = key
            .trim_start_matches('#')
            .parse()
            .map_err(|_| not_found(&what))?;
        self.read(versions, json!({ "number": number }), &what)
    }

    fn change<T: DeserializeOwned>(
        &self,
        versions: &Versions,
        variables: Value,
    ) -> Result<T, Error> {
        self.ask(versions, variables, |error| {
            let reason = match error.error_type.as_deref() {
                Some("FORBIDDEN") => Some(Reason::NoAccess),
                // The Issue was there a moment ago, so it is what to change it to.
                Some("NOT_FOUND" | "UNPROCESSABLE") => Some(Reason::BadChange),
                _ => None,
            };
            refusal(error, reason)
        })
    }

    fn set_status(&self, issue: &str, status: &str) -> Result<Option<Issue>, Error> {
        let variables = json!({"issue": issue, "status": status});
        let reply: SetStatusReply = self.change(&SET_STATUS, variables)?;
        Ok(reply.set_issue_status.issue.map(GithubIssue::into_issue))
    }

    /// Adds me to the assignees, next to those there are.
    fn assign(&self, issue: &str, me: &str) -> Result<Option<Issue>, Error> {
        let variables = json!({"issue": issue, "me": me});
        let reply: AssignReply = self.change(&ASSIGN, variables)?;
        let Some(assigned) = reply.add_assignees_to_assignable.assignable else {
            return Ok(None);
        };
        // GitHub says nothing about an assignee it leaves out.
        if !assigned.has(me) {
            let message = "GitHub ignored it: you need write access to the repository, and an \
                           Issue has room for 10 assignees";
            return Err(Error::new(Kind::Auth, message));
        }
        Ok(Some(assigned.issue.into_issue()))
    }

    /// Reads the Issue and Starts it once.
    fn try_start(&self, key: &str, rules: &Rules) -> Result<Started, Error> {
        let ToStartReply { viewer, repository } = self.read_issue(&ISSUE_TO_START, key)?;
        let ToStart {
            issue,
            planning_statuses,
        } = repository;
        let me = viewer.id;
        let statuses = planning_statuses.map_or_else(Vec::new, |statuses| statuses.nodes);
        let states: Vec<State> = (0..)
            .zip(&statuses)
            .map(|(position, status)| status.to_state(position))
            .collect();
        let state = match &issue.issue.status {
            Some(status) => {
                let known = states.iter().find(|state| state.id == status.id);
                // One that isn't listed counts as the last, so that it never
                // moves back.
                let last = || status.to_state(i64::MAX);
                known.cloned().unwrap_or_else(last)
            }
            None => issue.issue.closing.to_state(),
        };
        let stays_assigned = issue.has(&me).then_some(Skip::AlreadyMine);
        let plan = if states.is_empty() {
            rules.plan_assigning_only(
                &state,
                stays_assigned,
                Skip::NoStates("planning statuses"),
            )?
        } else {
            rules.plan(&state, stays_assigned, || Ok(rules.target(&states)))?
        };
        let id = issue.id;
        Ok(plan.follow_apart(
            issue.issue.into_issue(),
            |target| self.set_status(&id, &target.id),
            || self.assign(&id, &me),
        ))
    }

    /// The Issues of the repository that pass this filter, the newest first.
    fn list(&self, filter: &Value) -> Result<Vec<Issue>, Error> {
        let issues = pages(|after| {
            let variables = json!({"filter": filter, "after": after});
            let reply: RepositoryReply<ManyIssues> = self.read(&ISSUES, variables, "Issues")?;
            Ok(reply.repository.issues)
        })?;
        Ok(issues.into_iter().map(GithubIssue::into_issue).collect())
    }
}

impl Tracker for Github {
    fn get(&self, key: &str) -> Result<Issue, Error> {
        let reply: RepositoryReply<OneIssue> = self.read_issue(&ISSUE, key)?;
        Ok(reply.repository.issue.into_issue())
    }

    fn list_mine(&self) -> Result<Vec<Issue>, Error> {
        let login = self.my_login()?;
        self.list(&json!({ "assignee": login }))
            .inspect_err(|error| forget_wrong(&mut *self.lock_facts(), error))
    }

    fn list_all(&self) -> Result<Vec<Issue>, Error> {
        self.list(&json!({}))
    }

    fn start(&self, key: &str, rules: &Rules) -> Result<Started, Error> {
        let waits = |error: &Error| self.client.waits_out(error);
        let attempt = || start::retry_if(waits, || self.try_start(key, rules));
        start::retry_conflict(attempt)
    }

    fn facts(&self) -> Value {
        serde_json::to_value(&*self.lock_facts()).unwrap_or_default()
    }
}

impl AssignedIssue {
    fn has(&self, assignee: &str) -> bool {
        self.assignees.nodes.iter().any(|user| user.id == assignee)
    }
}

impl GithubIssue {
    fn into_issue(self) -> Issue {
        let state = match &self.status {
            // Its place doesn't matter here.
            Some(status) => status.to_state(0),
            None => self.closing.to_state(),
        };
        Issue {
            key: format!("#{}", self.number),
            title: self.title,
            url: self.url,
            state: state.name,
            native_kind: state.kind,
        }
    }
}

impl PlanningStatus {
    fn to_state(&self, position: i64) -> State {
        let kind = match self.category.key.as_str() {
            "started" => StateKind::Started,
            // The others, and any new one, say what they do to the Issue.
            _ => self.category.closing.kind(),
        };
        State {
            id: self.id.clone(),
            name: self.name.clone(),
            kind,
            position,
        }
    }
}

impl Closing {
    fn kind(&self) -> StateKind {
        match (self.state.as_str(), self.state_reason.as_deref()) {
            ("CLOSED", Some("NOT_PLANNED" | "DUPLICATE")) => StateKind::Cancelled,
            ("CLOSED", _) => StateKind::Done,
            _ => StateKind::Open,
        }
    }

    /// The state of an Issue without a planning status, which is before all of
    /// those.
    fn to_state(&self) -> State {
        let kind = self.kind();
        let name = match (kind, self.state_reason.as_deref()) {
            (StateKind::Cancelled, Some("DUPLICATE")) => "Duplicate",
            (StateKind::Cancelled, _) => "Not planned",
            (StateKind::Done, _) => "Closed",
            (StateKind::Open | StateKind::Started, _) => "Open",
        };
        State {
            id: String::new(),
            name: name.to_owned(),
            kind,
            position: -1,
        }
    }
}

/// What this error means, if it isn't about the token or its limits `otherwise`.
fn refusal(error: &GraphqlError, otherwise: Option<Reason>) -> Refusal {
    let reason = match error.error_type.as_deref() {
        Some("RATE_LIMITED" | "RATE_LIMIT") => Some(Reason::TooManyRequests),
        // The limit on many requests at once has no type.
        _ if http::is_rate_limit(&error.message) => Some(Reason::TooManyRequests),
        Some("INSUFFICIENT_SCOPES") => Some(Reason::NoAccess),
        _ => otherwise,
    };
    Refusal {
        reason,
        detail: error.message.clone(),
    }
}

fn not_found(what: &str) -> Error {
    tracker::not_found("GitHub", what)
}

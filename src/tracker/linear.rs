//! Linear, through its GraphQL API.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::clock;
use crate::config::{BaseUrl, StateKind, Text, TrackerOf};
use crate::error::{Error, Kind};
use crate::graphql::{Nodes, Page, pages};
use crate::http::{Budget, BudgetHeaders, Client, GraphqlError, Limit, Query, Reason, Refusal};
use crate::start::{self, Rules, Skip, Started};
use crate::token::Token;
use crate::tracker::{Answers, Extra, Issue, Position, Priority, State, Tracker};

/// How many keys fit in one question: the most Linear answers in one page.
const PAGE: usize = 250;

/// The text of a query that reads what moira shows of an Issue. Each label counts in
/// Linear's budget of work whether the Issue has it or not, so it asks for few of them.
macro_rules! with_issue_fields {
    ($text:literal) => {
        concat!(
            $text,
            "
fragment IssueFields on Issue {
  identifier title url state { id name type position }
  cycle { id } cycleTeam: team { activeCycle { id } }
  priority updatedAt labels(first: 5) { nodes { name } } assignedTo: assignee { name }
}"
        )
    };
}

const ISSUE: Query = Query {
    name: "Issue",
    text: with_issue_fields!(
        "query Issue($key: String!) {
  issue(id: $key) { ...IssueFields }
}"
    ),
    is_change: false,
};

const ISSUES_BY_KEY: Query = Query {
    name: "IssuesByKey",
    text: with_issue_fields!(
        "query IssuesByKey($keys: [ID!]!, $count: Int!) {
  issues(filter: { id: { in: $keys } }, first: $count, includeArchived: true) {
    nodes { ...IssueFields previousIdentifiers }
  }
}"
    ),
    is_change: false,
};

/// Also asks for the teams, since Linear finds no Issues in a team that isn't
/// there.
const ISSUES: Query = Query {
    name: "Issues",
    text: with_issue_fields!(
        "query Issues($teams: [String!]!, $filter: IssueFilter!, $after: String) {
  teams(filter: { key: { in: $teams } }, first: 250) { nodes { key } }
  issues(filter: $filter, first: 250, after: $after) {
    nodes { ...IssueFields }
    pageInfo { hasNextPage endCursor }
  }
}"
    ),
    is_change: false,
};

const SUGGESTED_BRANCH: Query = Query {
    name: "SuggestedBranch",
    text: "query SuggestedBranch($key: String!) {
  issue(id: $key) { branchName }
}",
    is_change: false,
};

const ISSUE_BY_BRANCH: Query = Query {
    name: "IssueByBranch",
    text: with_issue_fields!(
        "query IssueByBranch($branch: String!) {
  issueVcsBranchSearch(branchName: $branch) { ...IssueFields }
}"
    ),
    is_change: false,
};

/// All a Start needs to know, so that nothing has to be remembered between runs.
const ISSUE_TO_START: Query = Query {
    name: "IssueToStart",
    text: with_issue_fields!(
        "query IssueToStart($key: String!) {
  viewer { id }
  issue(id: $key) {
    ...IssueFields
    assignee { id name }
    team { states(first: 250) { nodes { id name type position } } }
  }
}"
    ),
    is_change: false,
};

const START: Query = Query {
    name: "Start",
    text: with_issue_fields!(
        "mutation Start($key: String!, $change: IssueUpdateInput!) {
  issueUpdate(id: $key, input: $change) {
    success
    issue { ...IssueFields }
  }
}"
    ),
    is_change: true,
};

/// Linear also counts how much work the requests are.
const BUDGETS: &[BudgetHeaders] = &[
    BudgetHeaders {
        total: "X-RateLimit-Requests-Limit",
        remaining: "X-RateLimit-Requests-Remaining",
        reset: "X-RateLimit-Requests-Reset",
        is_of_work: false,
    },
    BudgetHeaders {
        total: "X-RateLimit-Complexity-Limit",
        remaining: "X-RateLimit-Complexity-Remaining",
        reset: "X-RateLimit-Complexity-Reset",
        is_of_work: true,
    },
];

/// The types of Linear's states in the order of an Issue's life.
const TYPES: [&str; 7] = [
    "triage",
    "backlog",
    "unstarted",
    "started",
    "completed",
    "canceled",
    "duplicate",
];

pub struct Linear {
    client: Client,
    /// The keys of its teams.
    scope: Vec<Text>,
}

#[derive(Deserialize)]
struct IssueReply<T> {
    issue: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuggestedBranch {
    branch_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchReply {
    issue_vcs_branch_search: Option<LinearIssue>,
}

#[derive(Deserialize)]
struct ToStartReply {
    viewer: Me,
    issue: ToStart,
}

#[derive(Deserialize)]
struct Me {
    id: String,
}

#[derive(Deserialize)]
struct ToStart {
    #[serde(flatten)]
    issue: LinearIssue,
    assignee: Option<Assignee>,
    team: TeamStates,
}

#[derive(Deserialize)]
struct Assignee {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct TeamStates {
    states: Nodes<WorkflowState>,
}

/// What a Start changes in an Issue. What is missing stays.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Change<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    state_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignee_id: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangeReply {
    issue_update: Changed,
}

#[derive(Deserialize)]
struct Changed {
    success: bool,
    issue: Option<LinearIssue>,
}

/// An Issue as Linear describes it.
#[derive(Clone, Deserialize)]
struct LinearIssue {
    identifier: String,
    /// Its keys from before it moved to another team, if moira asked for them.
    #[serde(default, rename = "previousIdentifiers")]
    old_identifiers: Vec<String>,
    title: String,
    url: String,
    state: WorkflowState,
    cycle: Option<Cycle>,
    /// Its team, by another name than where moira also asks for the team's states.
    #[serde(default, rename = "cycleTeam")]
    team: CycleTeam,
    /// From 1 for urgent to 4 for low. 0 without one.
    #[serde(default)]
    priority: f64,
    #[serde(default, rename = "updatedAt")]
    updated_at: Option<String>,
    #[serde(default)]
    labels: Labels,
    /// By another name than where moira also asks who that is.
    #[serde(default, rename = "assignedTo")]
    assignee: Option<Named>,
}

#[derive(Clone, Default, Deserialize)]
struct Labels {
    nodes: Vec<Named>,
}

#[derive(Clone, Deserialize)]
struct Named {
    name: String,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Cycle {
    id: String,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CycleTeam {
    /// None between two cycles, or if the team has none.
    active_cycle: Option<Cycle>,
}

#[derive(Clone, Deserialize)]
struct WorkflowState {
    id: String,
    name: String,
    /// One of `TYPES`.
    #[serde(rename = "type")]
    state_type: String,
    /// Its place among the states of its type only.
    position: f64,
}

/// What Linear adds to an error.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ErrorExtensions {
    #[serde(rename = "type")]
    error_type: Option<String>,
    code: Option<String>,
    user_presentable_message: Option<String>,
}

#[derive(Deserialize)]
struct ManyReply {
    issues: Nodes<LinearIssue>,
}

#[derive(Deserialize)]
struct ListReply {
    teams: Nodes<Team>,
    issues: Page<LinearIssue>,
}

#[derive(Deserialize)]
struct Team {
    key: String,
}

impl Linear {
    pub fn new(tracker: &TrackerOf, token: &Token, limit: Option<Limit>) -> Self {
        let origin = tracker.account.base_url.as_ref();
        let origin = origin.map_or("https://api.linear.app", BaseUrl::as_str);
        let url = format!("{}/graphql", origin.trim_end_matches('/'));
        // Only an OAuth token would go with `Bearer`.
        let authorization = token.secret().to_owned();
        Self {
            client: Client::new("Linear", url, authorization, limit, BUDGETS),
            scope: tracker.scope.to_vec(),
        }
    }

    fn read<T: DeserializeOwned>(&self, query: &Query, variables: Value) -> Result<T, Error> {
        let explain = |error: &GraphqlError| refusal(error, None);
        self.client.graphql(query, variables, explain)
    }

    /// Reads something about one Issue.
    fn read_issue<T: DeserializeOwned>(&self, query: &Query, key: &str) -> Result<T, Error> {
        // The key is all there is to be wrong.
        let explain = |error: &GraphqlError| refusal(error, Some(Reason::Missing));
        let reply = self.client.graphql(query, json!({ "key": key }), explain);
        reply.map_err(|error| match error.kind {
            Kind::NotFound => not_found(&format!("Issue {key}")),
            _ => error,
        })
    }

    /// Makes the change, and returns the Issue as it is then, if Linear says so.
    fn change(&self, key: &str, change: &Change) -> Result<Option<Issue>, Error> {
        // It can't have been what moira read a moment ago.
        let explain = |error: &GraphqlError| refusal(error, Some(Reason::BadChange));
        let variables = json!({"key": key, "change": change});
        let reply: ChangeReply = self.client.graphql(&START, variables, explain)?;
        let Changed { success, issue } = reply.issue_update;
        if !success {
            let message = "Linear rejected the change without saying why";
            return Err(Error::new(Kind::Conflict, message));
        }
        Ok(issue.map(LinearIssue::into_issue))
    }

    /// Reads the Issue and Starts it once. Linear can't refuse a change because
    /// the Issue changed since then, so both requests follow right after each
    /// other.
    fn try_start(&self, key: &str, rules: &Rules) -> Result<Started, Error> {
        let ToStartReply { viewer: me, issue } = self.read_issue(&ISSUE_TO_START, key)?;
        let ToStart {
            issue,
            assignee,
            team,
        } = issue;
        let states = team.states.nodes.into_iter();
        let states: Vec<State> = states.map(WorkflowState::into_state).collect();
        let state = states.iter().find(|state| state.id == issue.state.id);
        let state = state.ok_or_else(|| {
            let message = "Linear has an Issue in a state its team doesn't have, try again";
            Error::new(Kind::Conflict, message)
        })?;
        // There is room for one assignee, and nobody loses an Issue to a Start.
        let stays_assigned = assignee.map(|assignee| match assignee.id == me.id {
            true => Skip::AlreadyMine,
            false => Skip::AssignedTo(assignee.name),
        });
        let plan = rules.plan(state, stays_assigned, || Ok(rules.target(&states)))?;
        Ok(plan.follow(issue.into_issue(), |target, assigns| {
            let change = Change {
                state_id: target.map(|state| &*state.id),
                assignee_id: assigns.then_some(&*me.id),
            };
            self.change(key, &change)
        }))
    }

    /// The Issues of the teams, of one assignee or of everybody.
    fn list(&self, only_mine: bool) -> Result<Vec<Issue>, Error> {
        let teams = self.scope.iter().map(|key| key.as_str().to_uppercase());
        let teams: Vec<String> = teams.collect();
        let mut filter = json!({"team": {"key": {"in": teams}}});
        if only_mine {
            filter["assignee"] = json!({"isMe": {"eq": true}});
        }
        let issues = pages(|after| {
            let variables = json!({"teams": teams, "filter": filter, "after": after});
            let reply: ListReply = self.read(&ISSUES, variables)?;
            let is_there = |key: &&String| reply.teams.nodes.iter().any(|team| team.key == **key);
            if let Some(key) = teams.iter().find(|key| !is_there(key)) {
                return Err(not_found(&format!("team {key}")));
            }
            Ok(reply.issues)
        })?;
        Ok(issues.into_iter().map(LinearIssue::into_issue).collect())
    }
}

impl Tracker for Linear {
    fn get(&self, key: &str) -> Result<Issue, Error> {
        let reply: IssueReply<LinearIssue> = self.read_issue(&ISSUE, key)?;
        Ok(reply.issue.into_issue())
    }

    fn get_many(&self, keys: &[String]) -> Answers<Issue> {
        let mut each = Vec::new();
        let mut down: Option<Error> = None;
        for keys in keys.chunks(PAGE) {
            let variables = json!({"keys": keys, "count": keys.len()});
            let ask = || self.read(&ISSUES_BY_KEY, variables);
            let reply: Result<ManyReply, Error> = down.clone().map_or_else(ask, Err);
            let issues = reply.map(|reply| reply.issues.nodes);
            down = issues.as_ref().err().cloned();
            each.extend(keys.iter().map(|key| {
                let issue = match &issues {
                    // Linear leaves out what it doesn't find.
                    Ok(issues) => issues
                        .iter()
                        .find(|issue| issue.has_key(key))
                        .map(|issue| issue.clone().into_issue())
                        .ok_or_else(|| not_found(&format!("Issue {key}"))),
                    Err(error) => Err(error.clone()),
                };
                (key.clone(), issue)
            }));
        }
        Answers { each, down }
    }

    fn list_mine(&self) -> Result<Vec<Issue>, Error> {
        self.list(true)
    }

    fn list_all(&self) -> Result<Vec<Issue>, Error> {
        self.list(false)
    }

    fn find_by_branch(&self, branch: &str) -> Result<Option<Issue>, Error> {
        let variables = json!({ "branch": branch });
        let reply: BranchReply = self.read(&ISSUE_BY_BRANCH, variables)?;
        Ok(reply.issue_vcs_branch_search.map(LinearIssue::into_issue))
    }

    fn suggested_branch(&self, key: &str) -> Result<Option<String>, Error> {
        let reply: IssueReply<SuggestedBranch> = self.read_issue(&SUGGESTED_BRANCH, key)?;
        Ok(Some(reply.issue.branch_name))
    }

    fn start(&self, key: &str, rules: &Rules) -> Result<Started, Error> {
        // After a wait the Issue can be somebody else's, so it is read again.
        let waits = |error: &Error| self.client.waits_out(error);
        let attempt = || start::retry_if(waits, || self.try_start(key, rules));
        start::retry_conflict(attempt)
    }

    fn budget(&self) -> Option<Budget> {
        self.client.budget()
    }

    /// Nothing: what moira needs comes along with the Issue.
    fn facts(&self) -> Value {
        Value::Null
    }
}

impl LinearIssue {
    fn has_key(&self, key: &str) -> bool {
        self.identifier == key || self.old_identifiers.iter().any(|old| old == key)
    }

    fn into_issue(self) -> Issue {
        let state = self.state.into_state();
        let current = self.team.active_cycle;
        let priorities = [
            Priority::Urgent,
            Priority::High,
            Priority::Medium,
            Priority::Low,
        ];
        let mut priorities = [1.0, 2.0, 3.0, 4.0].into_iter().zip(priorities);
        let priority = priorities.find(|(number, _)| *number == self.priority);
        let labels = self.labels.nodes.into_iter();
        let extra = Extra {
            priority: priority.map(|(_, priority)| priority),
            updated_at: self.updated_at.as_deref().and_then(clock::parse),
            labels: labels.map(|label| label.name).collect(),
            assignees: self.assignee.into_iter().map(|user| user.name).collect(),
        };
        Issue {
            extra,
            key: self.identifier,
            title: self.title,
            url: self.url,
            state: state.name,
            native_kind: state.kind,
            position: Some(state.position),
            is_in_current_cycle: current.map(|current| self.cycle == Some(current)),
        }
    }
}

impl WorkflowState {
    fn into_state(self) -> State {
        let kind = match self.state_type.as_str() {
            "started" => StateKind::Started,
            "completed" => StateKind::Done,
            "canceled" | "duplicate" => StateKind::Cancelled,
            // `triage`, `backlog`, `unstarted`, or one a newer Linear added.
            _ => StateKind::Open,
        };
        let stage = TYPES.iter().position(|name| *name == self.state_type);
        State {
            id: self.id,
            name: self.name,
            kind,
            position: Position::in_stage(stage, self.position),
        }
    }
}

/// What this error means. `wrong_input` is what it means that Linear can't use
/// the variables.
fn refusal(error: &GraphqlError, wrong_input: Option<Reason>) -> Refusal {
    let extensions = ErrorExtensions::deserialize(&error.extensions).unwrap_or_default();
    let error_type = extensions.error_type.as_deref();
    let reason = match (extensions.code.as_deref(), error_type) {
        (Some("RATELIMITED"), _) | (_, Some("ratelimited")) => Some(Reason::TooManyRequests),
        (_, Some("authentication error")) => Some(Reason::BadToken),
        (_, Some("forbidden" | "feature not accessible")) => Some(Reason::NoAccess),
        (_, Some("invalid input" | "user error")) => wrong_input,
        _ => None,
    };
    let text = extensions.user_presentable_message;
    Refusal {
        reason,
        detail: text.unwrap_or_else(|| error.message.clone()),
    }
}

fn not_found(what: &str) -> Error {
    Error::not_found("Linear", what)
}

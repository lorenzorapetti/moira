//! The PRs of GitHub, through its GraphQL API.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::ForgeAccess;
use crate::error::{Error, Kind};
use crate::forge::{
    Checks, Counts, Found, Head, Mergeability, PrState, PullRequest, Repository, Reviews,
};
use crate::github;
use crate::graphql::{Page, rest};
use crate::http::{Client, Query};

/// How many branches one query is about.
const AT_ONCE: usize = 20;
/// How many PRs of a branch the first query reads, and each one after it. More
/// than a few mean that forks have a branch of the same name.
const FIRST: u32 = 5;
const MORE: u32 = 50;
/// After how many queries moira gives up on finding the PR among those of forks.
const MOST_PAGES: usize = 5;

const PR_FIELDS: &str = "
fragment Found on PullRequestConnection {
  nodes {
    number title url state isDraft baseRefName headRefOid headRepositoryOwner { login }
    reviewDecision mergeable
    statusCheckRollup { contexts(first: 100) { ...Checks } }
  }
  pageInfo { hasNextPage endCursor }
}";

const CHECK_FIELDS: &str = "
fragment Checks on StatusCheckRollupContextConnection {
  nodes {
    ... on CheckRun {
      name status conclusion startedAt
      checkSuite { workflowRun { event workflow { name } } }
    }
    ... on StatusContext { context state createdAt }
  }
  pageInfo { hasNextPage endCursor }
}";

const MORE_CHECKS: &str = "
query Checks($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      statusCheckRollup { contexts(first: 100, after: $after) { ...Checks } }
    }
  }
}";

/// One GitHub, for every Project with its PRs there.
pub struct Github {
    client: Client,
    /// Why there is no use in asking for anything else.
    down: Option<Error>,
}

#[derive(Deserialize)]
struct Reply<T> {
    repository: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChecksReply {
    pull_request: WithChecks,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WithChecks {
    /// None if the commit has no checks.
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    contexts: Page<Check>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GithubPr {
    number: u64,
    title: String,
    url: String,
    state: String,
    is_draft: bool,
    base_ref_name: String,
    head_ref_oid: String,
    /// None if the fork is gone.
    head_repository_owner: Option<Owner>,
    review_decision: Option<String>,
    mergeable: String,
    #[serde(flatten)]
    checks: WithChecks,
}

#[derive(Deserialize)]
struct Owner {
    login: String,
}

/// A check run or, from older tools, the status of a commit.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Check {
    /// Of a check run.
    name: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    check_suite: Option<CheckSuite>,
    /// Of a commit status.
    context: Option<String>,
    state: Option<String>,
    /// In a format whose order is that of time.
    #[serde(alias = "createdAt")]
    started_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckSuite {
    workflow_run: Option<WorkflowRun>,
}

#[derive(Deserialize)]
struct WorkflowRun {
    event: String,
    workflow: Workflow,
}

#[derive(Deserialize)]
struct Workflow {
    name: String,
}

/// The next PRs of several branches.
#[derive(Deserialize)]
struct Pages {
    /// Whose repository it is now. GitHub finds one by its old name too.
    owner: Owner,
    /// By the branch's name in the query.
    #[serde(flatten)]
    branches: BTreeMap<String, Page<GithubPr>>,
}

/// The search for the PR of one branch.
struct Search<'a> {
    head: &'a Head,
    /// The best PR so far.
    found: Option<GithubPr>,
    /// The cursor the next page comes after.
    after: Option<String>,
    is_over: bool,
}

impl Search<'_> {
    /// Takes the next PRs of the branch, the newest first. An open one wins,
    /// otherwise the most recent. `renamed` is an owner's old and new name.
    fn add(&mut self, page: Page<GithubPr>, renamed: (&str, &str)) {
        self.after = page.next().map(str::to_owned);
        let (old, new) = renamed;
        let is_own = |login: &str| {
            let mut owners = self.head.owners.iter();
            owners.any(|owner| {
                let owner = if owner.eq_ignore_ascii_case(old) {
                    new
                } else {
                    owner
                };
                owner.eq_ignore_ascii_case(login)
            })
        };
        for pr in page.nodes {
            let owner = pr.head_repository_owner.as_ref();
            if !owner.is_some_and(|owner| is_own(&owner.login)) {
                continue;
            }
            if pr.state() == PrState::Open {
                self.found = Some(pr);
                self.is_over = true;
                return;
            }
            self.found.get_or_insert(pr);
        }
        self.is_over = self.after.is_none();
    }
}

impl Github {
    pub fn connect(host: &str, access: &ForgeAccess) -> Result<Self, Error> {
        let token = access
            .token(host)
            .map_err(|reason| Error::new(Kind::Auth, reason))?;
        Ok(Self {
            client: github::client(&access.api(host), token, None),
            down: None,
        })
    }

    /// Finds the PRs in this repository whose commits come from these branches.
    /// Once GitHub itself fails, it doesn't ask for the rest, which then have
    /// the same error.
    pub fn pull_requests(&mut self, repository: &Repository, heads: &[Head]) -> Vec<Found> {
        let mut lookups = Vec::new();
        for heads in heads.chunks(AT_ONCE) {
            let found = match &self.down {
                Some(error) => Err(error.clone()),
                None => self.find(repository, heads),
            };
            match found {
                Ok(found) => lookups.extend(found),
                Err(error) => {
                    lookups.extend(heads.iter().map(|_| Err(error.clone())));
                    if error.is_of_source() {
                        self.down = Some(error);
                    }
                }
            }
        }
        lookups
    }

    fn find(&self, repository: &Repository, heads: &[Head]) -> Result<Vec<Found>, Error> {
        let mut searches: Vec<Search> = heads
            .iter()
            .map(|head| Search {
                head,
                found: None,
                after: None,
                is_over: false,
            })
            .collect();
        for page in 0..MOST_PAGES {
            let mut going: Vec<&mut Search> = searches
                .iter_mut()
                .filter(|search| !search.is_over)
                .collect();
            if going.is_empty() {
                break;
            }
            let first = if page == 0 { FIRST } else { MORE };
            self.read_next(repository, &mut going, first)?;
        }
        Ok(searches
            .into_iter()
            .map(|search| self.conclude(repository, search))
            .collect())
    }

    /// Reads the next PRs of each of these branches with one query.
    fn read_next(
        &self,
        repository: &Repository,
        searches: &mut [&mut Search],
        first: u32,
    ) -> Result<(), Error> {
        let mut variables = json!({ "first": first });
        for (at, search) in searches.iter().enumerate() {
            variables[format!("branch{at}")] = json!(search.head.branch);
            variables[format!("after{at}")] = json!(search.after);
        }
        let text = search_query(searches.len());
        let query = Query {
            name: "PullRequests",
            text: &text,
            is_change: false,
        };
        let mut pages: Pages = self.read(repository, "its PRs and checks", &query, variables)?;
        for (at, search) in searches.iter_mut().enumerate() {
            let page = pages
                .branches
                .remove(&format!("branch{at}"))
                .ok_or_else(|| {
                    let message = "can't read the answer of GitHub: a branch is missing";
                    Error::new(Kind::Unavailable, message)
                })?;
            search.add(page, (&repository.owner, &pages.owner.login));
        }
        Ok(())
    }

    /// Turns the end of a search into its result, with the rest of the checks.
    fn conclude(&self, repository: &Repository, search: Search) -> Found {
        if !search.is_over {
            // An open one could still come.
            let message = format!(
                "too many forks have a PR from a branch named {}, so moira can't tell which is \
                 yours",
                search.head.branch
            );
            return Err(Error::new(Kind::Unavailable, message));
        }
        let Some(mut pr) = search.found else {
            return Ok(None);
        };
        let checks = match pr.checks.status_check_rollup.take() {
            Some(rollup) => sum_up(self.all_checks(repository, pr.number, rollup.contexts)?),
            None => None,
        };
        Ok(Some(pr.into_pull_request(checks)))
    }

    fn all_checks(
        &self,
        repository: &Repository,
        number: u64,
        first: Page<Check>,
    ) -> Result<Vec<Check>, Error> {
        rest(first, |after| {
            let query = Query {
                name: "Checks",
                text: &format!("{MORE_CHECKS}{CHECK_FIELDS}"),
                is_change: false,
            };
            let what = format!("the checks of PR #{number}");
            let variables = json!({"number": number, "after": after});
            let reply: ChecksReply = self.read(repository, &what, &query, variables)?;
            let rollup = reply.pull_request.status_check_rollup;
            // It was there a moment ago, so there is a new commit.
            let rollup = rollup.ok_or_else(|| {
                let message = format!("PR #{number} changed while moira read its checks");
                Error::new(Kind::Conflict, message)
            })?;
            Ok(rollup.contexts)
        })
    }

    fn read<T: serde::de::DeserializeOwned>(
        &self,
        repository: &Repository,
        what: &str,
        query: &Query,
        mut variables: Value,
    ) -> Result<T, Error> {
        variables["owner"] = json!(repository.owner);
        variables["name"] = json!(repository.name);
        let reply: Reply<T> = github::read(repository, what, |explain| {
            self.client.graphql(query, variables, explain)
        })?;
        Ok(reply.repository)
    }
}

/// The query for the next PRs of this many branches.
fn search_query(count: usize) -> String {
    let mut variables = String::new();
    let mut fields = String::new();
    for at in 0..count {
        let _ = write!(variables, ", $branch{at}: String!, $after{at}: String");
        let _ = write!(
            fields,
            "
    branch{at}: pullRequests(
      headRefName: $branch{at}, states: [OPEN, CLOSED, MERGED], first: $first, after: $after{at}
      orderBy: {{ field: CREATED_AT, direction: DESC }}
    ) {{ ...Found }}"
        );
    }
    format!(
        "query PullRequests($owner: String!, $name: String!, $first: Int!{variables}) {{
  repository(owner: $owner, name: $name) {{
    owner {{ login }}{fields}
  }}
}}{PR_FIELDS}{CHECK_FIELDS}"
    )
}

impl GithubPr {
    fn state(&self) -> PrState {
        match self.state.as_str() {
            "MERGED" => PrState::Merged,
            "CLOSED" => PrState::Closed,
            _ => PrState::Open,
        }
    }

    fn into_pull_request(self, checks: Option<Checks>) -> PullRequest {
        PullRequest {
            state: self.state(),
            number: self.number,
            title: self.title,
            url: self.url,
            draft: self.is_draft,
            base: self.base_ref_name,
            head_commit: self.head_ref_oid,
            reviews: match self.review_decision.as_deref() {
                Some("APPROVED") => Some(Reviews::Approved),
                Some("CHANGES_REQUESTED") => Some(Reviews::ChangesRequested),
                Some("REVIEW_REQUIRED") => Some(Reviews::ReviewRequired),
                _ => None,
            },
            mergeability: match self.mergeable.as_str() {
                "MERGEABLE" => Mergeability::Mergeable,
                "CONFLICTING" => Mergeability::Conflict,
                _ => Mergeability::Unknown,
            },
            checks,
        }
    }
}

/// Sums up checks as `gh pr checks` does. Of one that ran several times, only the
/// newest counts.
fn sum_up(mut checks: Vec<Check>) -> Option<Checks> {
    checks.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    let mut seen = HashSet::new();
    let mut counts = Counts::default();
    for check in &checks {
        if !seen.insert(check.identity()) {
            continue;
        }
        let count = match check.result() {
            "SUCCESS" => &mut counts.passed,
            "SKIPPED" | "NEUTRAL" => &mut counts.skipped,
            "ERROR" | "FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                &mut counts.failed
            }
            "CANCELLED" => &mut counts.cancelled,
            _ => &mut counts.pending,
        };
        *count += 1;
    }
    counts.sum_up()
}

impl Check {
    /// What two runs of the same check have in common.
    fn identity(&self) -> [Option<&str>; 4] {
        let run = self.check_suite.as_ref();
        let run = run.and_then(|suite| suite.workflow_run.as_ref());
        [
            self.context.as_deref(),
            self.name.as_deref(),
            run.map(|run| run.workflow.name.as_str()),
            run.map(|run| run.event.as_str()),
        ]
    }

    fn result(&self) -> &str {
        let result = match self.status.as_deref() {
            Some("COMPLETED") => &self.conclusion,
            Some(_) => &self.status,
            None => &self.state,
        };
        result.as_deref().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::ChecksState;

    /// Commit statuses with these states, each of another context.
    fn statuses(states: &[&str]) -> Vec<Check> {
        let status = |(at, state)| {
            let context = format!("check {at}");
            serde_json::from_value(json!({"context": context, "state": state})).unwrap()
        };
        states.iter().enumerate().map(status).collect()
    }

    fn run(event: &str, started_at: &str, status: &str, conclusion: Option<&str>) -> Check {
        serde_json::from_value(json!({
            "name": "test",
            "status": status,
            "conclusion": conclusion,
            "startedAt": started_at,
            "checkSuite": {"workflowRun": {"event": event, "workflow": {"name": "CI"}}},
        }))
        .unwrap()
    }

    #[test]
    fn what_failed_wins_over_what_is_pending_or_cancelled() {
        for (states, expected) in [
            (&[][..], None),
            (
                &["SUCCESS", "SKIPPED", "NEUTRAL"],
                Some(ChecksState::Passed),
            ),
            (&["SKIPPED"], Some(ChecksState::Passed)),
            (&["SUCCESS", "CANCELLED"], Some(ChecksState::Cancelled)),
            (&["CANCELLED", "EXPECTED"], Some(ChecksState::Pending)),
            (
                &["PENDING", "ERROR", "CANCELLED"],
                Some(ChecksState::Failed),
            ),
            (&["STARTUP_FAILURE"], Some(ChecksState::Failed)),
            (&["TIMED_OUT"], Some(ChecksState::Failed)),
            (&["ACTION_REQUIRED"], Some(ChecksState::Failed)),
            // One GitHub adds later.
            (&["SUCCESS", "THINKING"], Some(ChecksState::Pending)),
        ] {
            let state = sum_up(statuses(states)).map(|checks| checks.state);
            assert_eq!(state, expected, "{states:?}");
        }
    }

    #[test]
    fn only_the_newest_run_of_a_check_counts() {
        let old = "2026-12-21T22:09:16Z";
        let new = "2026-12-21T22:09:55Z";
        let failed = || run("push", old, "COMPLETED", Some("FAILURE"));

        let checks = sum_up(vec![failed(), run("push", new, "IN_PROGRESS", None)]).unwrap();
        assert_eq!(checks.state, ChecksState::Pending);
        assert_eq!(checks.counts.failed, 0);

        // Another event is another check.
        let other = run("pull_request", new, "COMPLETED", Some("SUCCESS"));
        let checks = sum_up(vec![failed(), other]).unwrap();
        assert_eq!(checks.state, ChecksState::Failed);
        assert_eq!(checks.counts.passed, 1);
    }
}

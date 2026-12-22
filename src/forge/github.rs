//! The PRs of GitHub, through its GraphQL API.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::ForgeAccess;
use crate::error::{Error, Kind};
use crate::forge::{
    Checks, Counts, Head, Mergeability, PrResult, PrState, PullRequest, Repository, Reviews,
};
use crate::github;
use crate::graphql::{Page, rest};
use crate::http::{Budget, Client, Limit, Query};

/// How many branches one query is about.
const AT_ONCE: usize = 20;
/// How many PRs of a branch the first query reads, and each one after it. More
/// than a few mean that forks have a branch of the same name.
const FIRST: u32 = 5;
const MORE: u32 = 50;
/// After how many queries moira gives up on finding the PR among those of forks.
const MOST_PAGES: usize = 5;

const PR_FIELDS: &str = "
fragment Prs on PullRequestConnection {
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
struct WithBody {
    number: u64,
    /// Empty without one.
    body: String,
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
    /// By the search's name in the query.
    #[serde(flatten)]
    searches: BTreeMap<String, Page<GithubPr>>,
}

/// The search for the PR of one branch. An open one wins, so those are asked for
/// apart from the others, of which a branch can have any number.
struct Search<'a> {
    head: &'a Head,
    open: Newest,
    ended: Newest,
}

/// The search for the branch's newest PR in one of these states.
struct Newest {
    /// Its name in the query.
    name: String,
    states: &'static [&'static str],
    found: Option<GithubPr>,
    /// The cursor the next page comes after.
    after: Option<String>,
    is_over: bool,
}

/// An owner GitHub knows by a new name.
struct Renamed<'a> {
    from: &'a str,
    to: &'a str,
}

impl Renamed<'_> {
    /// Whether an owner, by the old or the new name, has this login now.
    fn is_now(&self, owner: &str, login: &str) -> bool {
        let is_old = owner.eq_ignore_ascii_case(self.from);
        let owner = if is_old { self.to } else { owner };
        owner.eq_ignore_ascii_case(login)
    }
}

impl<'a> Search<'a> {
    /// `at` tells it apart from the others of a query.
    fn new(at: usize, head: &'a Head) -> Self {
        Self {
            head,
            open: Newest::new(format!("open{at}"), &["OPEN"]),
            ended: Newest::new(format!("ended{at}"), &["CLOSED", "MERGED"]),
        }
    }

    /// What there is still to ask for.
    fn going(&mut self) -> impl Iterator<Item = (&'a Head, &mut Newest)> {
        let has_open = self.open.found.is_some();
        let ended = (!has_open).then_some(&mut self.ended);
        let head = self.head;
        [Some(&mut self.open), ended]
            .into_iter()
            .flatten()
            .filter(|newest| !newest.is_over)
            .map(move |newest| (head, newest))
    }
}

impl Newest {
    fn new(name: String, states: &'static [&'static str]) -> Self {
        Self {
            name,
            states,
            found: None,
            after: None,
            is_over: false,
        }
    }

    /// Takes the next PRs, the newest first, from this branch or one of the same
    /// name in a fork.
    fn add(&mut self, page: Page<GithubPr>, head: &Head, renamed: &Renamed) {
        self.after = page.next().map(str::to_owned);
        let is_own = |pr: &GithubPr| {
            let login = pr.head_repository_owner.as_ref().map(|owner| &owner.login);
            let mut owners = head.owners.iter();
            login.is_some_and(|login| owners.any(|owner| renamed.is_now(owner, login)))
        };
        self.found = page.nodes.into_iter().find(is_own);
        self.is_over = self.found.is_some() || self.after.is_none();
    }

    /// The PR, or why moira can't tell whether there is one.
    fn conclude(self, head: &Head) -> Result<Option<GithubPr>, Error> {
        if self.is_over {
            return Ok(self.found);
        }
        let message = format!(
            "too many forks have a PR from a branch named {}, so moira can't tell which is yours",
            head.pushed_as
        );
        Err(Error::new(Kind::Unavailable, message))
    }
}

impl Github {
    pub fn connect(host: &str, access: &ForgeAccess, limit: Limit) -> Result<Self, Error> {
        let token = access
            .token(host)
            .map_err(|reason| Error::new(Kind::Auth, reason))?;
        Ok(Self {
            client: github::client(&access.api(host), token, Some(limit)),
            down: None,
        })
    }

    /// Why GitHub itself failed, if it did.
    pub fn failure(&self) -> Option<&Error> {
        self.down.as_ref()
    }

    /// What GitHub last said is left of its budget for requests, if it did.
    pub fn budget(&self) -> Option<Budget> {
        self.client.budget()
    }

    /// Finds the PRs in this repository whose commits come from these branches.
    /// Once GitHub itself fails, it doesn't ask for the rest, which then have
    /// the same error.
    pub fn pull_requests(&mut self, repository: &Repository, heads: &[Head]) -> Vec<PrResult> {
        let mut lookups = Vec::new();
        for heads in heads.chunks(AT_ONCE) {
            let found = match &self.down {
                Some(error) => Err(error.clone()),
                None => self.find(repository, heads),
            };
            match found {
                Ok(found) => {
                    // It can turn out only while reading the rest of the checks.
                    let mut errors = found.iter().filter_map(|found| found.as_ref().err());
                    self.down = errors.find(|error| error.is_of_account()).cloned();
                    lookups.extend(found);
                }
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

    /// Reads the descriptions of these PRs, by their numbers, until it fails. Then it
    /// also returns why.
    pub fn bodies(
        &self,
        repository: &Repository,
        numbers: &[u64],
    ) -> (BTreeMap<u64, String>, Option<Error>) {
        let mut bodies = BTreeMap::new();
        for numbers in numbers.chunks(AT_ONCE) {
            let mut fields = String::new();
            for number in numbers {
                let _ = write!(
                    fields,
                    "
    pr{number}: pullRequest(number: {number}) {{ number body }}"
                );
            }
            let query = Query {
                name: "Bodies",
                text: &format!(
                    "query Bodies($owner: String!, $name: String!) {{
  repository(owner: $owner, name: $name) {{{fields}
  }}
}}"
                ),
                is_change: false,
            };
            let what = "the descriptions of its PRs";
            let reply: Result<BTreeMap<String, WithBody>, Error> =
                self.read(repository, what, &query, json!({}));
            match reply {
                Ok(reply) => bodies.extend(reply.into_values().map(|pr| (pr.number, pr.body))),
                Err(error) => return (bodies, Some(error)),
            }
        }
        (bodies, None)
    }

    fn find(&self, repository: &Repository, heads: &[Head]) -> Result<Vec<PrResult>, Error> {
        let mut searches: Vec<Search> = heads
            .iter()
            .enumerate()
            .map(|(at, head)| Search::new(at, head))
            .collect();
        for page in 0..MOST_PAGES {
            let mut going: Vec<_> = searches.iter_mut().flat_map(Search::going).collect();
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

    /// Goes on with all of these searches with one query.
    fn read_next(
        &self,
        repository: &Repository,
        searches: &mut [(&Head, &mut Newest)],
        first: u32,
    ) -> Result<(), Error> {
        let mut variables = json!({ "first": first });
        for (head, newest) in &*searches {
            let name = &newest.name;
            variables[name] = json!(head.pushed_as);
            variables[format!("{name}After")] = json!(newest.after);
        }
        let text = search_query(searches.iter().map(|(_, newest)| &**newest));
        let query = Query {
            name: "PullRequests",
            text: &text,
            is_change: false,
        };
        let mut pages: Pages = self.read(repository, "its PRs and checks", &query, variables)?;
        let renamed = Renamed {
            from: &repository.owner,
            to: &pages.owner.login,
        };
        for (head, newest) in searches {
            let page = pages.searches.remove(&newest.name).ok_or_else(|| {
                let message = "can't read the answer of GitHub: a branch is missing";
                Error::new(Kind::Unavailable, message)
            })?;
            newest.add(page, head, &renamed);
        }
        Ok(())
    }

    /// Turns the end of a search into its result, with the rest of the checks.
    fn conclude(&self, repository: &Repository, search: Search) -> PrResult {
        let found = match search.open.conclude(search.head)? {
            Some(open) => Some(open),
            None => search.ended.conclude(search.head)?,
        };
        let Some(mut pr) = found else {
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

/// The query for the next PRs of these searches.
fn search_query<'a>(searches: impl Iterator<Item = &'a Newest>) -> String {
    let mut variables = String::new();
    let mut fields = String::new();
    for Newest { name, states, .. } in searches {
        let _ = write!(variables, ", ${name}: String!, ${name}After: String");
        let states = states.join(", ");
        let _ = write!(
            fields,
            "
    {name}: pullRequests(
      headRefName: ${name}, states: [{states}], first: $first, after: ${name}After
      orderBy: {{ field: CREATED_AT, direction: DESC }}
    ) {{ ...Prs }}"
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
            "ERROR" | "FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED" => &mut counts.failed,
            "CANCELLED" => &mut counts.cancelled,
            // Also STARTUP_FAILURE and STALE, as for gh.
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
            (&["SUCCESS", "STARTUP_FAILURE"], Some(ChecksState::Pending)),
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

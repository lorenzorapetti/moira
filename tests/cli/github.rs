//! A Project whose Issues live in GitHub.

use std::fs;
use std::time::Duration;

use serde_json::{Value, json};

use crate::http::Github;
use crate::sandbox::{self, Run, Sandbox, failure, listed, now, refresh, without_facts, writes};

/// A sandbox with the repo `home/moira`, a Project bound to this GitHub.
pub fn sandbox(github: &Github) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_github_at("home/moira", &github.server.url);
    sandbox.moira_in("home/moira", &["list"]);
    sandbox
}

fn assert_refreshed(run: &Run, warnings: &[&str]) {
    sandbox::assert_refreshed(run, "github", warnings);
}

fn issue(number: u32, title: &str, state: &str, category: &str, kind: &str) -> Value {
    json!({
        "key": format!("#{number}"),
        "title": title,
        "url": format!("https://github.com/acme/shop/issues/{number}"),
        "state": state,
        "category": category,
        "kind": kind,
    })
}

/// My Issues that aren't done or cancelled. "In progress" is mapped to Review by
/// the sandbox's config.
fn my_issues() -> Value {
    json!([
        issue(42, "Fix the login", "Todo", "Open", "open"),
        issue(12, "Rotate the keys", "In progress", "Review", "started"),
        issue(9, "Older than planning statuses", "Open", "Open", "open"),
    ])
}

#[test]
fn refresh_fetches_my_issues_that_are_not_done_for_list() {
    let github = Github::start();
    let sandbox = sandbox(&github);

    assert_refreshed(&refresh(&sandbox), &[]);

    let requests = github.server.take_requests();
    let paths: Vec<&str> = requests.iter().map(|request| &*request.path).collect();
    assert_eq!(paths, ["POST /graphql Viewer", "POST /graphql Issues"]);
    for request in &requests {
        assert_eq!(request.authorization.as_deref(), Some("Bearer github_test"));
    }
    let variables = json!({
        "owner": "acme",
        "name": "shop",
        "filter": {"assignee": "me"},
        "after": null,
    });
    assert_eq!(requests[1].body["variables"], variables);
    assert_eq!(listed(&sandbox)["issues"], my_issues());
}

#[test]
fn my_issues_are_read_page_by_page() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let mut first = Github::fixture("mine");
    let mut second = first.clone();
    let issues = &mut first["data"]["repository"]["issues"];
    issues["pageInfo"]["hasNextPage"] = json!(true);
    let nodes = issues["nodes"].as_array_mut().unwrap();
    let rest = nodes.split_off(1);
    second["data"]["repository"]["issues"]["nodes"] = json!(rest);
    github.answers("Issues", &second);
    let operation = Github::operation("Issues");
    let first = first.to_string();
    github.server.reply_once(&operation, 200, "", &first);

    assert_refreshed(&refresh(&sandbox), &[]);

    let pages = github.take_variables("Issues").into_iter();
    let pages: Vec<Value> = pages.map(|variables| variables["after"].clone()).collect();
    assert_eq!(pages, [Value::Null, json!("cursor-1")]);
    assert_eq!(listed(&sandbox)["issues"], my_issues());
}

#[test]
fn an_unknown_number_in_a_branch_name_is_only_a_warning() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    for branch in ["42-login", "404-page", "99999999999-bottles"] {
        sandbox.worktree("home/moira", branch);
    }
    github.replies("Issue", "not_found");

    let run = refresh(&sandbox);

    assert_refreshed(
        &run,
        &[
            "GitHub has no Issue #404, or the token has no access to it",
            "GitHub has no Issue #99999999999, or the token has no access to it",
        ],
    );
    // #42 came with my Issues, and the last one is no number of GitHub's.
    assert_eq!(
        github.take_variables("Issue"),
        [json!({"owner": "acme", "name": "shop", "number": 404})]
    );
    let worktrees = &listed(&sandbox)["worktrees"];
    let found = worktrees.as_array().unwrap().iter();
    let found = found.map(|worktree| &worktree["issue"]);
    let login = found.clone().find(|issue| issue["key"] == "#42").unwrap();
    assert_eq!(login["title"], "Fix the login");
    assert_eq!(login["guess"], true);
    let page = found.clone().find(|issue| issue["key"] == "#404").unwrap();
    assert_eq!(page["error"]["kind"], "not_found");
}

/// Adds a Project in this folder of `home`, bound to the same account without
/// a scope.
pub fn add_project_without_scope(sandbox: &Sandbox, name: &str) {
    let folder = format!("home/{name}");
    sandbox.repo(&folder);
    sandbox.moira_in(&folder, &["list"]);
    let file = sandbox.dir("config/moira/config.toml");
    let config = fs::read_to_string(&file).unwrap();
    let path = sandbox.path(&folder);
    let binding = format!("[project.{path:?}]\naccount = \"lab\"\n");
    fs::write(&file, config + &binding).unwrap();
}

#[test]
fn the_scope_defaults_to_the_repository_of_origin() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    add_project_without_scope(&sandbox, "other");
    let refresh_other = || sandbox.moira(&["refresh", "--project", "other", "--json"]);
    let problem = "the Project's remote origin isn't a repository on 127.0.0.1, so give it a \
                   scope such as [\"owner/name\"]";
    let problem = ("config".to_owned(), problem.to_owned());
    assert_eq!(failure(&refresh_other()), problem);
    let elsewhere = "git@gitlab.example.com:acme/other.git";
    sandbox.run_in("home/other", "git", &["remote", "add", "origin", elsewhere]);
    assert_eq!(failure(&refresh_other()), problem);
    assert_eq!(github.server.take_paths(), [""; 0]);

    let origin = "git@127.0.0.1:acme/other.git";
    sandbox.run_in(
        "home/other",
        "git",
        &["remote", "set-url", "origin", origin],
    );
    assert_refreshed(&refresh_other(), &[]);

    let variables = &github.take_variables("Issues")[0];
    assert_eq!(variables["name"], "other");
}

#[test]
fn a_repository_without_a_name_does_not_stop_the_other_projects() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    // Before `moira` in the order of a refresh.
    add_project_without_scope(&sandbox, "alone");

    assert_eq!(failure(&refresh(&sandbox)).0, "config");

    let run = sandbox.moira(&["list", "--project", "moira", "--json"]);
    let issues = without_facts(run.json()["projects"][0]["issues"].clone());
    assert_eq!(issues, my_issues());
}

/// Both have a #42, and it isn't the same one.
#[test]
fn issues_of_two_repositories_are_kept_apart() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    add_project_without_scope(&sandbox, "other");
    let origin = "git@127.0.0.1:acme/other.git";
    sandbox.run_in("home/other", "git", &["remote", "add", "origin", origin]);
    assert_refreshed(
        &sandbox.moira(&["refresh", "--project", "moira", "--json"]),
        &[],
    );
    let mut others = Github::fixture("mine");
    others["data"]["repository"]["issues"]["nodes"][0]["title"] = json!("Another one");
    github.answers("Issues", &others);
    assert_refreshed(
        &sandbox.moira(&["refresh", "--project", "other", "--json"]),
        &[],
    );

    let projects = sandbox.moira(&["list", "--json"]).json()["projects"].clone();

    assert_eq!(projects[0]["issues"][0]["title"], "Fix the login");
    assert_eq!(projects[1]["issues"][0]["title"], "Another one");
}

#[test]
fn a_failure_says_why_and_keeps_the_old_issues() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    assert_refreshed(&refresh(&sandbox), &[]);
    let error = |error_type: &str, message: &str| {
        let error = json!({"type": error_type, "path": ["repository"], "message": message});
        json!({"data": {"repository": null}, "errors": [error]})
    };
    let limit = "API rate limit already exceeded for user ID 1.";
    let secondary = json!({"message": "You have exceeded a secondary rate limit."});
    let retry = "Retry-After: 30\r\n";
    let wait = "GitHub allows no more requests for 30 s";
    for (status, headers, reply, kind, message) in [
        (
            401,
            "",
            Github::fixture("unauthorized"),
            "auth",
            "GitHub rejected the token: Bad credentials",
        ),
        (
            200,
            "",
            Github::fixture("no_repository"),
            "not_found",
            "GitHub has no repository acme/shop, or the token has no access to it",
        ),
        (
            200,
            "",
            error("FORBIDDEN", "Your organization wants SSO."),
            "auth",
            "GitHub doesn't let the token see repository acme/shop: Your organization wants SSO.",
        ),
        (
            200,
            retry,
            error("RATE_LIMITED", limit),
            "rate_limited",
            wait,
        ),
        (403, retry, secondary.clone(), "rate_limited", wait),
        (
            403,
            "",
            secondary,
            "rate_limited",
            "GitHub allows no more requests for a while",
        ),
        (
            502,
            "",
            json!({"message": "Something went wrong"}),
            "unavailable",
            "GitHub answered 502: Something went wrong",
        ),
    ] {
        let operation = Github::operation("Issues");
        let reply = reply.to_string();
        github
            .server
            .reply_with(&operation, status, headers, &reply);

        let failed = failure(&refresh(&sandbox));

        assert_eq!(failed, (kind.to_owned(), message.to_owned()));
        assert_eq!(listed(&sandbox)["issues"], my_issues());
        sandbox.time_passes(Duration::from_secs(60));
    }
}

/// The token is fine, so it is worth asking for the next one.
#[test]
fn a_forbidden_repository_does_not_stop_the_other_projects() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    // Before `moira` in the order of a refresh.
    add_project_without_scope(&sandbox, "alone");
    let origin = "git@127.0.0.1:acme/alone.git";
    sandbox.run_in("home/alone", "git", &["remote", "add", "origin", origin]);
    let error = json!({"type": "FORBIDDEN", "path": ["repository"], "message": "Use SSO."});
    let refused = json!({"data": {"repository": null}, "errors": [error]}).to_string();
    let operation = Github::operation("Issues");
    github.server.reply_once(&operation, 200, "", &refused);

    assert_eq!(failure(&refresh(&sandbox)).0, "auth");

    let run = sandbox.moira(&["list", "--project", "moira", "--json"]);
    let issues = without_facts(run.json()["projects"][0]["issues"].clone());
    assert_eq!(issues, my_issues());
}

#[test]
fn my_login_is_remembered_until_it_can_be_wrong() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    add_project_without_scope(&sandbox, "other");
    let origin = "git@127.0.0.1:acme/other.git";
    sandbox.run_in("home/other", "git", &["remote", "add", "origin", origin]);
    let logins_asked = || github.take_variables("Viewer").len();

    // Once for both Projects, and not again in the next refresh.
    assert_refreshed(&refresh(&sandbox), &[]);
    assert_eq!(logins_asked(), 1);
    assert_refreshed(&refresh(&sandbox), &[]);
    assert_eq!(logins_asked(), 0);

    // The next token can be somebody else's.
    let operation = Github::operation("Issues");
    let rejected = Github::fixture("unauthorized").to_string();
    github.server.reply_once(&operation, 401, "", &rejected);
    assert_eq!(failure(&refresh(&sandbox)).0, "auth");
    assert_refreshed(&refresh(&sandbox), &[]);
    assert_eq!(logins_asked(), 1);
}

/// GitHub says when the count starts again, not how long to wait.
#[test]
fn a_used_up_hour_is_a_rate_limit_until_its_reset() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let reset = now() / 1000 + 1000;
    let headers = format!("X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {reset}\r\n");
    let error = json!({"errors": [{"type": "RATE_LIMITED", "message": "API rate limit"}]});
    let operation = Github::operation("Viewer");
    let server = &github.server;
    server.reply_with(&operation, 200, &headers, &error.to_string());

    let (kind, message) = failure(&refresh(&sandbox));

    assert_eq!(kind, "rate_limited");
    let wait = message.strip_prefix("GitHub allows no more requests for ");
    let wait = wait.and_then(|wait| wait.strip_suffix(" s"));
    let wait: u64 = wait.expect(&message).parse().unwrap();
    assert!((900..=1000).contains(&wait), "{message}");
}

#[test]
fn a_github_without_planning_statuses_still_has_issues() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    knows_no_statuses(&github, "Issues", &without_statuses("mine"));

    assert_refreshed(&refresh(&sandbox), &[]);

    let take_queries = || -> Vec<bool> {
        let queries = github.server.take_requests().into_iter();
        queries
            .filter(|request| request.path == Github::operation("Issues"))
            .map(|request| request.body["query"].as_str().unwrap().contains("status {"))
            .collect()
    };
    assert_eq!(take_queries(), [true, false]);
    // The next refresh remembers it.
    assert_refreshed(&refresh(&sandbox), &[]);
    assert_eq!(take_queries(), [false]);
    assert_eq!(
        listed(&sandbox)["issues"],
        json!([
            issue(42, "Fix the login", "Open", "Open", "open"),
            issue(12, "Rotate the keys", "Open", "Open", "open"),
            issue(9, "Older than planning statuses", "Open", "Open", "open"),
        ])
    );
}

/// This GitHub refuses the operation with planning statuses, and then answers
/// the one without.
fn knows_no_statuses(github: &Github, operation: &str, reply: &Value) {
    github.answers(operation, reply);
    let refused = Github::fixture("undefined_field").to_string();
    let operation = Github::operation(operation);
    github.server.reply_once(&operation, 200, "", &refused);
}

/// The fixture as a GitHub without planning statuses would answer.
fn without_statuses(name: &str) -> Value {
    fn remove(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.remove("status");
                fields.remove("planningStatuses");
                fields.values_mut().for_each(remove);
            }
            Value::Array(items) => items.iter_mut().for_each(remove),
            _ => {}
        }
    }
    let mut reply = Github::fixture(name);
    remove(&mut reply);
    reply
}

fn start(sandbox: &Sandbox) -> Run {
    sandbox.moira_in("home/moira", &["start", "#42", "--json"])
}

/// The planning status with this name in the fixtures.
fn status(name: &str) -> Value {
    let reply = Github::fixture("to_start");
    let statuses = &reply["data"]["repository"]["planningStatuses"]["nodes"];
    let mut statuses = statuses.as_array().unwrap().iter();
    statuses
        .find(|status| status["name"] == name)
        .unwrap()
        .clone()
}

/// #42 with this planning status, if any, and these assignees.
fn issue_42(status_name: Option<&str>, assignees: &[&str]) -> Value {
    let reply = Github::fixture("to_start");
    let mut issue = reply["data"]["repository"]["issue"].clone();
    let status = status_name.map(status);
    if let Some(status) = &status {
        issue["state"] = status["category"]["state"].clone();
        issue["stateReason"] = status["category"]["stateReason"].clone();
    }
    issue["status"] = json!(status);
    let assignees: Vec<Value> = assignees.iter().map(|id| json!({"id": id})).collect();
    issue["assignees"]["nodes"] = json!(assignees);
    issue
}

/// GitHub's answer to a Start's first question about this Issue.
fn to_start(issue: &Value) -> Value {
    let mut reply = Github::fixture("to_start");
    reply["data"]["repository"]["issue"] = issue.clone();
    reply
}

fn moved(issue: &Value) -> Value {
    json!({"data": {"setIssueStatus": {"issue": issue}}})
}

fn assigned(issue: &Value) -> Value {
    json!({"data": {"addAssigneesToAssignable": {"assignable": issue}}})
}

/// #42 has this planning status, if any, and these assignees. Both changes work.
pub fn has_issue_42_in(github: &Github, status: Option<&str>, assignees: &[&str]) {
    github.answers("IssueToStart", &to_start(&issue_42(status, assignees)));
    let started = Some("In progress");
    github.answers("SetStatus", &moved(&issue_42(started, assignees)));
    let everybody = [assignees, &[ME]].concat();
    github.answers("Assign", &assigned(&issue_42(started, &everybody)));
}

/// The changes since the requests were last taken, by operation.
fn take_changes(github: &Github) -> Vec<(String, Value)> {
    let requests = github.server.take_requests().into_iter();
    requests
        .filter_map(|request| {
            let operation = request.path.strip_prefix("POST /graphql ")?.to_owned();
            let is_change = ["SetStatus", "Assign"].contains(&&*operation);
            is_change.then(|| (operation, request.body["variables"].clone()))
        })
        .collect()
}

fn set_status() -> (String, Value) {
    let variables = json!({"issue": "I_42", "status": status("In progress")["id"]});
    ("SetStatus".to_owned(), variables)
}

fn assign_me() -> (String, Value) {
    ("Assign".to_owned(), json!({"issue": "I_42", "me": ME}))
}

const ME: &str = "U_me";
const ANN: &str = "U_ann";

#[test]
fn open_makes_a_branch_from_the_number_and_title_and_starts_the_issue() {
    let github = Github::start();
    github.replies("Issue", "issue_42");
    has_issue_42_in(&github, Some("Todo"), &[]);
    let sandbox = sandbox(&github);

    let args = ["open", "#42", "--no-tab", "--json"];
    let run = sandbox.moira_in("home/moira", &args);

    let json = run.json();
    assert_eq!(json["branch"], "42-fix-the-login", "{run:?}");
    assert_eq!(json["created"], true);
    assert_eq!(json["writes"], writes("moved", "assigned"));
    assert_eq!(run.code, Some(0));
    assert_eq!(take_changes(&github), [set_status(), assign_me()]);
    let issue = &listed(&sandbox)["worktrees"][0]["issue"];
    assert_eq!(issue["key"], "#42");
    assert_eq!(issue["guess"], false);
}

#[test]
fn each_part_of_a_start_is_skipped_on_its_own() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let done = "skipped: already done";
    let cancelled = "skipped: already cancelled";
    let mine = "skipped: already mine";
    for (status, assignees, outcomes, changes) in [
        // Others stay assigned.
        (
            Some("Backlog"),
            &[ANN][..],
            ["moved", "assigned"],
            vec![set_status(), assign_me()],
        ),
        (None, &[ME], ["moved", mine], vec![set_status()]),
        (
            Some("In progress"),
            &[],
            ["skipped: already there", "assigned"],
            vec![assign_me()],
        ),
        (
            Some("In review"),
            &[ANN, ME],
            ["skipped: already further", mine],
            vec![],
        ),
        (Some("Done"), &[], [done, done], vec![]),
        (Some("Not planned"), &[], [cancelled, cancelled], vec![]),
        (Some("Duplicate"), &[], [cancelled, cancelled], vec![]),
    ] {
        has_issue_42_in(&github, status, assignees);

        let run = start(&sandbox);

        let expected = writes(outcomes[0], outcomes[1]);
        assert_eq!(run.json()["writes"], expected, "{status:?}");
        assert_eq!(run.code, Some(0));
        assert_eq!(take_changes(&github), changes, "{status:?}");
    }
}

#[test]
fn without_planning_statuses_a_start_only_assigns() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let mut open = issue_42(None, &[]);
    let mut empty = to_start(&open);
    empty["data"]["repository"]["planningStatuses"]["nodes"] = json!([]);
    github.answers("IssueToStart", &empty);
    open["assignees"]["nodes"] = json!([{"id": ME}]);
    github.answers("Assign", &assigned(&open));
    let expected = writes("skipped: no planning statuses", "assigned");

    let run = start(&sandbox);

    assert_eq!(run.json()["writes"], expected);
    assert_eq!(run.code, Some(0));
    assert_eq!(take_changes(&github), [assign_me()]);

    // The same if GitHub doesn't even know the field.
    knows_no_statuses(&github, "IssueToStart", &without_statuses("to_start"));
    let run = start(&sandbox);
    assert_eq!(run.json()["writes"], expected);
    assert_eq!(take_changes(&github), [assign_me()]);

    let run = sandbox.moira_in("home/moira", &["start", "#42"]);
    assert_eq!(
        run.stdout,
        "#42 stays Open, since there are no planning statuses\nAssigned #42 to you\n"
    );
    assert_eq!(run.stderr, "");
}

/// One change that failed.
fn refused(error_type: &str, message: &str) -> Value {
    json!({"data": null, "errors": [{"type": error_type, "path": ["change"], "message": message}]})
}

#[test]
fn one_part_of_a_start_can_fail_alone() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    has_issue_42_in(&github, Some("Todo"), &[]);
    github.answers("SetStatus", &refused("FORBIDDEN", "Not for you."));

    let run = start(&sandbox);

    let reason = "failed: GitHub doesn't let the token do this: Not for you.";
    let mut expected = writes(reason, "assigned");
    expected[0]["error_kind"] = json!("auth");
    assert_eq!(run.json()["writes"], expected);
    assert_eq!(run.code, Some(1));
}

/// GitHub leaves out who can't be assigned, without an error.
#[test]
fn an_assignment_github_ignores_is_a_failure() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    has_issue_42_in(&github, Some("Todo"), &[ANN]);
    github.answers("Assign", &assigned(&issue_42(Some("In progress"), &[ANN])));

    let run = start(&sandbox);

    let reason = "failed: GitHub ignored it: you need write access to the repository, and an \
                  Issue has room for 10 assignees";
    let mut expected = writes("moved", reason);
    expected[1]["error_kind"] = json!("auth");
    assert_eq!(run.json()["writes"], expected);
    assert_eq!(run.code, Some(1));
}

/// The part that worked the first time isn't "already" so the second time.
#[test]
fn a_rejected_part_is_retried_once_and_the_other_stays_done() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    has_issue_42_in(&github, Some("Todo"), &[ME]);
    let operation = Github::operation("IssueToStart");
    let first = to_start(&issue_42(Some("Todo"), &[])).to_string();
    github.server.reply_once(&operation, 200, "", &first);
    let rejected = refused("UNPROCESSABLE", "No such status.").to_string();
    let operation = Github::operation("SetStatus");
    github.server.reply_once(&operation, 200, "", &rejected);

    let run = start(&sandbox);

    assert_eq!(run.json()["writes"], writes("moved", "assigned"));
    assert_eq!(
        take_changes(&github),
        [set_status(), assign_me(), set_status()]
    );
}

#[test]
fn a_start_waits_once_for_a_short_rate_limit() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    has_issue_42_in(&github, Some("Todo"), &[]);
    let limited = refused("RATE_LIMITED", "Slow down.").to_string();
    let operation = Github::operation("SetStatus");
    let server = &github.server;
    server.reply_once(&operation, 200, "Retry-After: 1\r\n", &limited);

    let run = start(&sandbox);

    assert_eq!(run.json()["writes"], writes("moved", "assigned"));
    // Nothing was asked for while GitHub wanted moira to wait.
    assert_eq!(
        take_changes(&github),
        [set_status(), set_status(), assign_me()]
    );
}

/// The preview can fail in ways moira doesn't know, which says nothing about
/// the assignees.
#[test]
fn an_unknown_error_of_the_move_does_not_stop_the_assignment() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    has_issue_42_in(&github, Some("Todo"), &[]);
    github.answers("SetStatus", &refused("NEW_ERROR", "Statuses are off."));

    let run = start(&sandbox);

    let mut expected = writes("failed: GitHub failed: Statuses are off.", "assigned");
    expected[0]["error_kind"] = json!("unavailable");
    assert_eq!(run.json()["writes"], expected);
    assert_eq!(take_changes(&github), [set_status(), assign_me()]);
}

#[test]
fn an_issue_in_a_status_github_does_not_list_can_be_started() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    for (name, outcome) in [
        ("Todo", "moved"),
        // It can't be told how far it is, so it stays.
        ("In review", "skipped: already further"),
    ] {
        has_issue_42_in(&github, Some(name), &[]);
        let mut reply = to_start(&issue_42(Some(name), &[]));
        let status = &mut reply["data"]["repository"]["issue"]["status"];
        status["id"] = json!("IS_retired");
        github.answers("IssueToStart", &reply);

        let run = start(&sandbox);

        assert_eq!(run.json()["writes"], writes(outcome, "assigned"), "{name}");
    }
}

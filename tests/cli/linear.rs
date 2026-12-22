//! A Project whose Issues live in Linear.

use serde_json::{Value, json};

use crate::http::Linear;
use crate::sandbox::{Run, Sandbox, writes};

/// A sandbox with the repo `home/moira`, a Project bound to this Linear.
fn sandbox(linear: &Linear) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_linear_at("home/moira", &linear.server.url);
    sandbox.moira_in("home/moira", &["list"]);
    sandbox
}

fn refresh(sandbox: &Sandbox) -> Run {
    sandbox.moira(&["refresh", "--json"])
}

/// What a refresh says when nothing went wrong but these warnings.
fn assert_refreshed(run: &Run, warnings: &[&str]) {
    let source = json!({"name": "lab", "kind": "linear", "error": null, "warnings": warnings});
    assert_eq!(run.json(), json!({"sources": [source]}));
    assert_eq!(run.code, Some(0));
}

/// The kind and message of what went wrong in a refresh.
fn failure(run: &Run) -> (String, String) {
    assert_eq!(run.code, Some(1), "{run:?}");
    let error = run.json()["sources"][0]["error"].clone();
    let text = |field: &str| error[field].as_str().unwrap().to_owned();
    (text("kind"), text("message"))
}

/// The Project as `moira list` has it.
fn listed(sandbox: &Sandbox) -> Value {
    sandbox.moira(&["list", "--json"]).json()["projects"][0].clone()
}

/// My two Issues that aren't done or cancelled, with the mapping of the
/// sandbox's config.
fn my_issues() -> Value {
    json!([
        {
            "key": "ENG-12",
            "title": "Fix the login",
            "url": "https://linear.app/lab/issue/ENG-12/fix-the-login",
            "state": "Todo",
            "category": "Open",
            "kind": "open",
        },
        {
            "key": "OPS-7",
            "title": "Rotate the keys",
            "url": "https://linear.app/lab/issue/OPS-7/rotate-the-keys",
            "state": "In Progress",
            "category": "Review",
            "kind": "started",
        },
    ])
}

#[test]
fn refresh_fetches_my_issues_that_are_not_done_for_list() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);

    assert_refreshed(&refresh(&sandbox), &[]);

    let requests = linear.server.take_requests();
    assert_eq!(requests.len(), 1);
    // A personal key goes without `Bearer`.
    assert_eq!(requests[0].authorization.as_deref(), Some("linear_test"));
    let filter = &requests[0].body["variables"]["filter"];
    assert_eq!(
        *filter,
        json!({
            "team": {"key": {"in": ["ENG", "OPS"]}},
            "assignee": {"isMe": {"eq": true}},
        })
    );
    assert_eq!(listed(&sandbox)["issues"], my_issues());
}

#[test]
fn my_issues_are_read_page_by_page() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    let mut first = Linear::fixture("mine");
    let mut second = first.clone();
    let issues = |page: &Value| page["data"]["issues"]["nodes"].clone();
    first["data"]["issues"]["nodes"] = json!([issues(&first)[0]]);
    first["data"]["issues"]["pageInfo"]["hasNextPage"] = json!(true);
    second["data"]["issues"]["nodes"] = json!([issues(&second)[1]]);
    let operation = Linear::operation("Issues");
    linear.server.reply(&operation, 200, &second.to_string());
    let first = first.to_string();
    linear.server.reply_once(&operation, 200, "", &first);

    assert_refreshed(&refresh(&sandbox), &[]);

    let pages = linear.take_variables("Issues").into_iter();
    let pages: Vec<Value> = pages.map(|variables| variables["after"].clone()).collect();
    assert_eq!(pages, [Value::Null, json!("cursor-1")]);
    assert_eq!(listed(&sandbox)["issues"], my_issues());
}

#[test]
fn an_unknown_key_does_not_stop_the_other_issues_of_worktrees() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    for branch in ["eng-12-login", "eng-404", "eng-5-api"] {
        sandbox.worktree("home/moira", branch);
    }
    // Linear says nothing about the key it doesn't know.
    linear.replies("IssuesByKey", "by_key");

    let run = refresh(&sandbox);

    let message = "Linear has no Issue ENG-404, or the token has no access to it";
    assert_refreshed(&run, &[message]);
    // ENG-12 came with my Issues.
    assert_eq!(
        linear.take_variables("IssuesByKey"),
        [json!({"keys": ["ENG-404", "ENG-5"], "count": 2})]
    );
    let worktrees = &listed(&sandbox)["worktrees"];
    let issue = |at: usize| &worktrees[at]["issue"];
    assert_eq!(issue(0)["title"], "Fix the login");
    assert_eq!(issue(1)["error"]["kind"], "not_found");
    assert_eq!(issue(2)["title"], "Research the API");
    assert_eq!(issue(2)["kind"], "done");
    assert_eq!(issue(2)["guess"], true);
}

#[test]
fn an_issue_that_moved_to_another_team_is_found_by_its_old_key() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    sandbox.worktree("home/moira", "eng-99-api");
    let mut moved = Linear::fixture("by_key");
    let issue = &mut moved["data"]["issues"]["nodes"][0];
    issue["previousIdentifiers"] = json!(["ENG-99"]);
    let operation = Linear::operation("IssuesByKey");
    linear.server.reply(&operation, 200, &moved.to_string());

    assert_refreshed(&refresh(&sandbox), &[]);

    let issue = &listed(&sandbox)["worktrees"][0]["issue"];
    assert_eq!(issue["title"], "Research the API");
}

#[test]
fn an_answer_with_errors_is_a_failure_and_keeps_the_old_issues() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    assert_refreshed(&refresh(&sandbox), &[]);
    let mut partial = Linear::fixture("mine");
    partial["errors"] = Linear::fixture("internal")["errors"].clone();
    let internal = "Linear failed: Something went wrong.";
    let limited = "Linear allows no more requests for 30 s";
    for (status, reply, kind, message) in [
        (200, Linear::fixture("internal"), "unavailable", internal),
        // The data that came along doesn't count.
        (200, partial, "unavailable", internal),
        (
            401,
            Linear::fixture("unauthorized"),
            "auth",
            "Linear rejected the token: You need to authenticate to access this operation.",
        ),
        (
            429,
            Linear::fixture("rate_limited"),
            "rate_limited",
            limited,
        ),
        // Whatever the status, the error says what it is.
        (
            400,
            Linear::fixture("rate_limited"),
            "rate_limited",
            limited,
        ),
    ] {
        let operation = Linear::operation("Issues");
        let server = &linear.server;
        server.reply_with(
            &operation,
            status,
            "Retry-After: 30\r\n",
            &reply.to_string(),
        );

        let failed = failure(&refresh(&sandbox));

        assert_eq!(failed, (kind.to_owned(), message.to_owned()));
        assert_eq!(listed(&sandbox)["issues"], my_issues());
    }
}

#[test]
fn what_is_no_linear_is_unavailable() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    for (status, body) in [(200, "<html>"), (200, "{}"), (404, "<html>")] {
        let operation = Linear::operation("Issues");
        linear.server.reply(&operation, status, body);
        let (kind, message) = failure(&refresh(&sandbox));
        assert_eq!(kind, "unavailable", "{message}");
    }
}

/// Linear itself would only find no Issues.
#[test]
fn a_team_the_token_cannot_see_is_a_failure() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    let mut mine = Linear::fixture("mine");
    mine["data"]["teams"]["nodes"] = json!([{"key": "ENG"}]);
    let operation = Linear::operation("Issues");
    linear.server.reply(&operation, 200, &mine.to_string());

    let failed = failure(&refresh(&sandbox));

    let message = "Linear has no team OPS, or the token has no access to it";
    assert_eq!(failed, ("not_found".to_owned(), message.to_owned()));
}

fn start(sandbox: &Sandbox) -> Run {
    sandbox.moira_in("home/moira", &["start", "ENG-12", "--json"])
}

/// ENG-12 is in this state of its team, and this user's if there is one. A
/// change puts it In Progress.
fn has_issue_12_in(linear: &Linear, state: &str, assignee: Option<(&str, &str)>) {
    let mut reply = Linear::fixture("to_start");
    let issue = &mut reply["data"]["issue"];
    issue["state"] = state_of_team(state);
    issue["assignee"] = json!(assignee.map(|(id, name)| json!({"id": id, "name": name})));
    let operation = Linear::operation("IssueToStart");
    linear.server.reply(&operation, 200, &reply.to_string());
    linear.replies("Start", "updated");
}

/// The state with this name in the fixtures.
fn state_of_team(name: &str) -> Value {
    let reply = Linear::fixture("to_start");
    let states = &reply["data"]["issue"]["team"]["states"]["nodes"];
    let mut states = states.as_array().unwrap().iter();
    states.find(|state| state["name"] == name).unwrap().clone()
}

const ME: (&str, &str) = ("01b00000-0000-4000-8000-000000000001", "Me");
const ANN: (&str, &str) = ("01b00000-0000-4000-8000-000000000002", "Ann Other");

#[test]
fn open_uses_the_branch_name_linear_suggests_and_starts_the_issue() {
    let linear = Linear::start();
    linear.replies("Issue", "issue_12");
    linear.replies("SuggestedBranch", "branch");
    has_issue_12_in(&linear, "Todo", None);
    let sandbox = sandbox(&linear);

    let args = ["open", "ENG-12", "--no-tab", "--json"];
    let run = sandbox.moira_in("home/moira", &args);

    let json = run.json();
    assert_eq!(json["branch"], "me/eng-12-fix-the-login", "{run:?}");
    assert_eq!(json["created"], true);
    assert_eq!(json["writes"], writes("moved", "assigned"));
    assert_eq!(run.code, Some(0));
    let issue = &listed(&sandbox)["worktrees"][0]["issue"];
    assert_eq!(issue["key"], "ENG-12");
    assert_eq!(issue["guess"], false);
}

#[test]
fn an_issue_linear_does_not_have_opens_nothing() {
    let linear = Linear::start();
    linear.replies("Issue", "not_found");
    let sandbox = sandbox(&linear);

    let args = ["open", "ENG-12", "--no-tab", "--json"];
    let run = sandbox.moira_in("home/moira", &args);

    let message = "Linear has no Issue ENG-12, or the token has no access to it";
    let error = json!({"error": {"kind": "not_found", "message": message}});
    assert_eq!(run.json(), error);
    assert_eq!(run.code, Some(1));
    assert_eq!(listed(&sandbox)["worktrees"], json!([]));
}

#[test]
fn start_moves_the_issue_forward_and_assigns_me_in_one_change() {
    let linear = Linear::start();
    has_issue_12_in(&linear, "Todo", None);
    let sandbox = sandbox(&linear);

    let run = start(&sandbox);

    assert_eq!(run.json()["writes"], writes("moved", "assigned"));
    assert_eq!(run.code, Some(0));
    assert_eq!(
        linear.take_variables("Start"),
        [json!({
            "key": "ENG-12",
            // The first started state in Linear's order.
            "change": {"stateId": state_of_team("In Progress")["id"], "assigneeId": ME.0},
        })]
    );
}

#[test]
fn each_part_of_a_start_is_skipped_on_its_own() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    let started = state_of_team("In Progress")["id"].clone();
    let done = "skipped: already done";
    let cancelled = "skipped: already cancelled";
    for (state, assignee, outcomes, change) in [
        (
            "Triage",
            Some(ANN),
            ["moved", "skipped: assigned to Ann Other"],
            Some(json!({"stateId": started})),
        ),
        (
            "In Progress",
            None,
            ["skipped: already there", "assigned"],
            Some(json!({"assigneeId": ME.0})),
        ),
        (
            "In Review",
            Some(ME),
            ["skipped: already further", "skipped: already mine"],
            None,
        ),
        ("Done", Some(ANN), [done, done], None),
        ("Canceled", None, [cancelled, cancelled], None),
        ("Duplicate", None, [cancelled, cancelled], None),
    ] {
        has_issue_12_in(&linear, state, assignee);

        let run = start(&sandbox);

        let json = run.json();
        assert_eq!(json["writes"], writes(outcomes[0], outcomes[1]), "{state}");
        assert_eq!(run.code, Some(0));
        let changes = linear.take_variables("Start").into_iter();
        let changes: Vec<Value> = changes.map(|change| change["change"].clone()).collect();
        assert_eq!(changes, Vec::from_iter(change), "{state}");
    }
}

/// The position of a state only counts among those of its type.
#[test]
fn states_of_one_category_are_in_linears_order() {
    let linear = Linear::start();
    has_issue_12_in(&linear, "Todo", Some(ME));
    let sandbox = sandbox(&linear);
    sandbox.configure_start(
        "",
        "state_map = { Todo = \"Review\", \"In Review\" = \"Review\" }",
    );

    let run = start(&sandbox);

    // Todo is the first state of the kind started now.
    let expected = writes("skipped: already there", "skipped: already mine");
    assert_eq!(run.json()["writes"], expected);

    sandbox.configure_start("", "start_state = \"In Review\"");
    let run = start(&sandbox);
    assert_eq!(run.json()["writes"][0]["outcome"], "moved");
}

#[test]
fn says_in_words_whose_issue_it_stays() {
    let linear = Linear::start();
    has_issue_12_in(&linear, "Todo", Some(ANN));
    let sandbox = sandbox(&linear);

    let run = sandbox.moira_in("home/moira", &["start", "ENG-12"]);

    assert_eq!(
        run.stdout,
        "Moved ENG-12 to In Progress\nENG-12 stays assigned to Ann Other\n"
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_change_linear_does_not_make_is_a_failure() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    let mut unsuccessful = Linear::fixture("updated");
    unsuccessful["data"]["issueUpdate"] = json!({"success": false, "issue": null});
    let mut forbidden = Linear::fixture("invalid_input");
    let extensions = &mut forbidden["errors"][0]["extensions"];
    extensions["type"] = json!("forbidden");
    extensions["userPresentableMessage"] = json!("Your key is read-only.");
    for (reply, kind, reason) in [
        (
            Linear::fixture("invalid_input"),
            "conflict",
            "Linear rejected the change: stateId must be a state of the Issue's team.",
        ),
        (
            unsuccessful,
            "conflict",
            "Linear rejected the change without saying why",
        ),
        (
            forbidden,
            "auth",
            "Linear doesn't let the token do this: Your key is read-only.",
        ),
    ] {
        has_issue_12_in(&linear, "Todo", Some(ME));
        let operation = Linear::operation("Start");
        linear.server.reply(&operation, 200, &reply.to_string());

        let run = start(&sandbox);

        let mut expected = writes(&format!("failed: {reason}"), "skipped: already mine");
        expected[0]["error_kind"] = json!(kind);
        assert_eq!(run.json()["writes"], expected);
        assert_eq!(run.code, Some(1));
    }
}

#[test]
fn a_start_waits_once_for_a_short_rate_limit() {
    let linear = Linear::start();
    has_issue_12_in(&linear, "Todo", None);
    let sandbox = sandbox(&linear);
    let limited = Linear::fixture("rate_limited").to_string();
    let operation = Linear::operation("Start");
    let server = &linear.server;
    server.reply_once(&operation, 429, "Retry-After: 1\r\n", &limited);

    let run = start(&sandbox);

    assert_eq!(run.json()["writes"], writes("moved", "assigned"));
    assert_eq!(linear.take_variables("Start").len(), 2);
}

/// Linear can't tell that the Issue changed, so moira has to look.
#[test]
fn an_issue_somebody_took_during_the_wait_stays_theirs() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    has_issue_12_in(&linear, "Todo", Some(ANN));
    let mut free = Linear::fixture("to_start");
    free["data"]["issue"]["assignee"] = Value::Null;
    let operation = Linear::operation("IssueToStart");
    let server = &linear.server;
    server.reply_once(&operation, 200, "", &free.to_string());
    let limited = Linear::fixture("rate_limited").to_string();
    let operation = Linear::operation("Start");
    server.reply_once(&operation, 429, "Retry-After: 1\r\n", &limited);

    let run = start(&sandbox);

    let expected = writes("moved", "skipped: assigned to Ann Other");
    assert_eq!(run.json()["writes"], expected);
    let changes = linear.take_variables("Start");
    assert_eq!(changes.len(), 2);
    let started = state_of_team("In Progress")["id"].clone();
    assert_eq!(changes[1]["change"], json!({"stateId": started}));
}

#[test]
fn a_rejected_change_is_retried_once_after_reading_the_issue_again() {
    let linear = Linear::start();
    let sandbox = sandbox(&linear);
    // By the second time, somebody took the Issue and replaced the state.
    has_issue_12_in(&linear, "Todo", Some(ANN));
    let operation = Linear::operation("IssueToStart");
    let server = &linear.server;
    let gone = state_of_team("In Progress")["id"].clone();
    let new = "01b00000-0000-4000-8000-000000000099";
    let mut newer = Linear::fixture("to_start");
    newer["data"]["issue"]["assignee"] = json!({"id": ANN.0, "name": ANN.1});
    let newer = newer.to_string().replace(gone.as_str().unwrap(), new);
    server.reply(&operation, 200, &newer);
    let older = Linear::fixture("to_start").to_string();
    server.reply_once(&operation, 200, "", &older);
    let rejected = Linear::fixture("invalid_input").to_string();
    server.reply_once(&Linear::operation("Start"), 200, "", &rejected);

    let run = start(&sandbox);

    let expected = writes("moved", "skipped: assigned to Ann Other");
    assert_eq!(run.json()["writes"], expected);
    let changes = linear.take_variables("Start").into_iter();
    let changes: Vec<Value> = changes.map(|change| change["change"].clone()).collect();
    assert_eq!(
        changes,
        [
            json!({"stateId": gone, "assigneeId": ME.0}),
            json!({"stateId": new}),
        ]
    );

    // The second rejection is the last.
    server.reply(&Linear::operation("Start"), 200, &rejected);
    let run = start(&sandbox);
    assert_eq!(run.json()["writes"][0]["error_kind"], "conflict");
    assert_eq!(linear.take_variables("Start").len(), 2);
}

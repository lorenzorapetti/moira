//! `moira start`: moving an Issue forward and assigning it to me.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::http::{COLLEAGUE_ID, Orbit, USER_ID, fixture};
use crate::sandbox::{Run, Sandbox, error, sandbox, share_the_scope, writes};

fn start(sandbox: &Sandbox, key: &str) -> Run {
    sandbox.moira_in("home/moira", &["start", key, "--json"])
}

#[test]
fn start_moves_the_issue_forward_and_adds_me() {
    let orbit = Orbit::start();
    orbit.has_issue_9_in("Todo", &[COLLEAGUE_ID]);
    let sandbox = sandbox(&orbit);

    let run = start(&sandbox, "moira-9");

    assert_eq!(
        run.json(),
        json!({
            "project": "moira",
            "project_path": sandbox.path("home/moira"),
            "key": "MOIRA-9",
            "writes": writes("moved", "assigned"),
            "warnings": [],
        })
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(
        orbit.take_changes(),
        [json!({
            "expected_version": 4_503_599_627_370_486_u64,
            "status_id": Orbit::state("In Progress"),
            "assignee_ids": [COLLEAGUE_ID, USER_ID],
        })]
    );
}

#[test]
fn each_part_is_skipped_on_its_own() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let started = Orbit::state("In Progress");
    for (state, assignees, outcomes, change) in [
        (
            "Backlog",
            &[USER_ID][..],
            ["moved", "skipped: already mine"],
            Some(json!({"status_id": started})),
        ),
        (
            "In Progress",
            &[],
            ["skipped: already there", "assigned"],
            Some(json!({"assignee_ids": [USER_ID]})),
        ),
        (
            "In Review",
            &[COLLEAGUE_ID, USER_ID],
            ["skipped: already further", "skipped: already mine"],
            None,
        ),
        (
            "Done",
            &[COLLEAGUE_ID],
            ["skipped: already done", "skipped: already done"],
            None,
        ),
        (
            "Duplicate",
            &[],
            ["skipped: already cancelled", "skipped: already cancelled"],
            None,
        ),
    ] {
        orbit.has_issue_9_in(state, assignees);
        orbit.server.take_requests();

        let run = start(&sandbox, "MOIRA-9");

        let json = run.json();
        assert_eq!(json["writes"], writes(outcomes[0], outcomes[1]), "{state}");
        let warnings = match state {
            "Done" | "Duplicate" => {
                json!([format!("MOIRA-9 is already {state}")])
            }
            _ => json!([]),
        };
        assert_eq!(json["warnings"], warnings);
        assert_eq!(run.code, Some(0));
        let changes = change.map(|mut change| {
            change["expected_version"] = json!(4_503_599_627_370_486_u64);
            change
        });
        assert_eq!(orbit.take_changes(), Vec::from_iter(changes), "{state}");
    }
}

#[test]
fn the_config_chooses_the_start_state() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    // Both states are of one category, so Orbit's order says which is further.
    sandbox.configure_start("start_state = \"in review\"", "");
    orbit.has_issue_9_in("In Progress", &[USER_ID]);
    let run = start(&sandbox, "MOIRA-9");
    assert_eq!(run.json()["writes"][0]["outcome"], "moved");
    assert_eq!(
        orbit.take_changes()[0]["status_id"],
        Orbit::state("In Review")
    );

    // The Project's own choice wins.
    sandbox.configure_start("", "start_state = \"In Progress\"");
    orbit.has_issue_9_in("In Review", &[USER_ID]);
    let run = start(&sandbox, "MOIRA-9");
    assert_eq!(
        run.json()["writes"],
        writes("skipped: already further", "skipped: already mine")
    );
}

#[test]
fn a_start_state_orbit_does_not_have_fails_only_the_move() {
    let orbit = Orbit::start();
    orbit.has_issue_9_in("Todo", &[]);
    let sandbox = sandbox(&orbit);
    sandbox.configure_start("start_state = \"Doing\"", "");
    // The states are known, but this one can be new.
    sandbox.moira(&["refresh"]);
    orbit.server.take_requests();

    let run = start(&sandbox, "MOIRA-9");

    let reason = "the start_state Doing isn't a state of the Tracker with the kind started";
    let mut expected = writes(&format!("failed: {reason}"), "assigned");
    expected[0]["error_kind"] = json!("config");
    assert_eq!(run.json()["writes"], expected);
    assert_eq!(run.code, Some(1));
    let paths = orbit.server.take_paths();
    assert!(paths.contains(&Orbit::statuses()), "{paths:?}");

    let run = sandbox.moira_in("home/moira", &["start", "MOIRA-9"]);
    assert_eq!(run.stdout, "Assigned MOIRA-9 to you\n");
    assert_eq!(
        run.stderr,
        format!("error: can't move MOIRA-9 forward: {reason}\n")
    );
}

#[test]
fn a_start_state_has_to_be_of_the_kind_started() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    sandbox.configure_start("start_state = \"Done\"", "");

    let run = start(&sandbox, "MOIRA-9");

    assert_eq!(run.json()["writes"][0]["error_kind"], "config");
    assert_eq!(run.code, Some(1));
    assert!(orbit.take_changes().is_empty());
}

#[test]
fn what_was_skipped_stays_so_if_the_issue_cannot_be_read_again() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    let issue = Orbit::issue_9("Todo", &[USER_ID]).to_string();
    orbit.fails(&Orbit::change("MOIRA-9"), 409, "conflict");
    orbit.fails(&Orbit::issue("MOIRA-9"), 500, "rate_limited");
    let server = &orbit.server;
    server.reply_once(&Orbit::issue("MOIRA-9"), 200, "", &issue);

    let run = start(&sandbox, "MOIRA-9");

    let mut expected = writes(
        "failed: Orbit answered 500: Try again later.",
        "skipped: already mine",
    );
    expected[0]["error_kind"] = json!("unavailable");
    assert_eq!(run.json()["writes"], expected);
}

#[test]
fn a_change_that_was_made_counts_even_if_its_state_is_unknown() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    // The config maps this state to nothing, so its kind decides in `list`.
    sandbox.configure_start("start_state = \"In Review\"", "");
    sandbox.moira(&["refresh"]);
    let mut changed = Orbit::issue_9("In Review", &[USER_ID]);
    changed["status_id"] = json!("01a00000-0000-7000-8000-000000000019");
    let change = Orbit::change("MOIRA-9");
    orbit.server.reply(&change, 200, &changed.to_string());

    let run = start(&sandbox, "MOIRA-9");

    assert_eq!(
        run.json()["writes"],
        writes("moved", "skipped: already mine")
    );
    assert_eq!(run.code, Some(0));
    let list = sandbox.moira(&["list", "--json"]).json();
    let issue = &list["projects"][0]["issues"][0];
    assert_eq!(issue["key"], "MOIRA-9");
    assert_eq!(issue["state"], "In Review");
    assert_eq!(issue["kind"], "started");
}

#[test]
fn a_conflict_is_retried_once_after_reading_the_issue_again() {
    let orbit = Orbit::start();
    orbit.has_issue_9_in("Todo", &[]);
    let sandbox = sandbox(&orbit);
    let conflict = fixture("conflict");
    let change = Orbit::change("MOIRA-9");
    // By the second time, somebody moved it and took it.
    let mut newer = Orbit::issue_9("In Review", &[COLLEAGUE_ID]);
    newer["version"] = json!(7);
    let older = Orbit::issue_9("Todo", &[]).to_string();
    let server = &orbit.server;
    server.reply(&Orbit::issue("MOIRA-9"), 200, &newer.to_string());
    server.reply_once(&Orbit::issue("MOIRA-9"), 200, "", &older);
    server.reply_once(&change, 409, "", &conflict);

    let run = start(&sandbox, "MOIRA-9");

    assert_eq!(
        run.json()["writes"],
        writes("skipped: already further", "assigned")
    );
    assert_eq!(run.code, Some(0));
    let changes = orbit.take_changes();
    assert_eq!(changes.len(), 2);
    assert_eq!(
        changes[1],
        json!({"expected_version": 7, "assignee_ids": [COLLEAGUE_ID, USER_ID]})
    );

    // The second conflict is the last.
    server.reply(&change, 409, &conflict);
    let run = start(&sandbox, "MOIRA-9");
    assert_eq!(orbit.take_changes().len(), 2);
    let json = run.json();
    assert_eq!(json["writes"][0]["outcome"], "skipped: already further");
    assert_eq!(json["writes"][1]["error_kind"], "conflict");
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_rejected_change_reads_the_states_again() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);
    // Somebody replaced the state moira remembers.
    let gone = Orbit::state("In Progress");
    let new = "01a00000-0000-7000-8000-000000000019";
    let server = &orbit.server;
    server.reply(
        &Orbit::statuses(),
        200,
        &fixture("statuses").replace(&gone, new),
    );
    let mut changed = Orbit::issue_9("In Progress", &[USER_ID]);
    changed["status_id"] = json!(new);
    let change = Orbit::change("MOIRA-9");
    server.reply(&change, 200, &changed.to_string());
    server.reply_once(&change, 422, "", &fixture("validation_failed"));

    let run = start(&sandbox, "MOIRA-9");

    assert_eq!(
        run.json()["writes"],
        writes("moved", "skipped: already mine")
    );
    let states = orbit.take_changes().into_iter();
    let states: Vec<Value> = states.map(|change| change["status_id"].clone()).collect();
    assert_eq!(states, [gone.as_str(), new]);
}

#[test]
fn a_rate_limit_is_waited_for_once_if_it_is_short() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    let limited = fixture("rate_limited");
    let change = Orbit::change("MOIRA-9");
    let server = &orbit.server;

    server.reply_once(&change, 429, "Retry-After: 1\r\n", &limited);
    let began = Instant::now();
    let run = start(&sandbox, "MOIRA-9");
    assert_eq!(
        run.json()["writes"],
        writes("moved", "skipped: already mine")
    );
    assert!(began.elapsed() >= Duration::from_secs(1));
    assert_eq!(orbit.take_changes().len(), 2);

    // How often it asks: once more after a short wait, but not after one that
    // leaves too little of the 5 s.
    for (wait, times) in [("1", 2), ("4", 1), ("30", 1)] {
        let headers = format!("Retry-After: {wait}\r\n");
        server.reply_with(&change, 429, &headers, &limited);
        let began = Instant::now();
        let run = start(&sandbox, "MOIRA-9");
        assert!(began.elapsed() < Duration::from_secs(5));
        let mut expected = writes(
            &format!("failed: Orbit allows no more requests for {wait} s"),
            "skipped: already mine",
        );
        expected[0]["error_kind"] = json!("rate_limited");
        assert_eq!(run.json()["writes"], expected);
        assert_eq!(run.code, Some(1));
        assert_eq!(orbit.take_changes().len(), times);
        sandbox.time_passes(Duration::from_secs(30));
    }
}

#[test]
fn an_issue_that_cannot_be_read_fails_both_parts() {
    let orbit = Orbit::start();
    orbit.fails(&Orbit::issue("MOIRA-9"), 404, "not_found");
    let sandbox = sandbox(&orbit);
    let reason = "Orbit has no Issue MOIRA-9, or the token has no access to it";

    let run = start(&sandbox, "MOIRA-9");
    let outcome = format!("failed: {reason}");
    let mut expected = writes(&outcome, &outcome);
    for part in 0..2 {
        expected[part]["error_kind"] = json!("not_found");
    }
    assert_eq!(run.json()["writes"], expected);
    assert_eq!(run.code, Some(1));

    let run = sandbox.moira_in("home/moira", &["start", "MOIRA-9"]);
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        format!("error: can't Start MOIRA-9: {reason}\n")
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn an_orbit_that_does_not_answer_is_given_up_on_in_time() {
    // It takes the connection, and that is all.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    let url = format!("http://{}", silent.local_addr().unwrap());
    sandbox.bind_to_orbit("home/moira", &url);

    let began = Instant::now();
    let run = start(&sandbox, "MOIRA-9");

    // Rex stops an action after 30 s, and a Start isn't all of it.
    assert!(began.elapsed() < Duration::from_secs(8));
    assert_eq!(run.json()["writes"][0]["error_kind"], "unavailable");
    assert_eq!(run.code, Some(1));
}

#[test]
fn says_in_words_what_start_did() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let start = || sandbox.moira_in("home/moira", &["start", "MOIRA-9"]);

    orbit.has_issue_9_in("Todo", &[]);
    let run = start();
    assert_eq!(
        run.stdout,
        "Moved MOIRA-9 to In Progress\nAssigned MOIRA-9 to you\n"
    );
    assert_eq!(run.stderr, "");

    orbit.has_issue_9_in("In Review", &[USER_ID]);
    let run = start();
    assert_eq!(
        run.stdout,
        "MOIRA-9 is already In Review\nMOIRA-9 is already assigned to you\n"
    );

    orbit.has_issue_9_in("Done", &[]);
    let run = start();
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, "warning: MOIRA-9 is already Done\n");
    assert_eq!(run.code, Some(0));
}

#[test]
fn start_needs_a_key_of_the_project() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.repo("home/other");

    let run = start(&sandbox, "feature");
    assert_eq!(run.json()["error"]["kind"], "usage", "{run:?}");
    assert_eq!(run.code, Some(2));

    // This repo isn't a Project yet, and Start doesn't make it one.
    let run = sandbox.moira_in("home/other", &["start", "MOIRA-9", "--json"]);
    assert_eq!(run.json()["error"]["kind"], "usage", "{run:?}");
    assert_eq!(sandbox.state_of("home/other"), Value::Null);
    assert!(orbit.server.take_requests().is_empty());

    // Outside any repo, the scopes decide.
    orbit.has_issue_9();
    let run = sandbox.moira(&["start", "MOIRA-9", "--json"]);
    assert_eq!(run.json()["project"], "moira", "{run:?}");
    assert_eq!(run.code, Some(0));
}

#[test]
fn list_shows_the_issue_as_start_left_it() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);

    start(&sandbox, "MOIRA-9");

    let list = sandbox.moira(&["list", "--json"]).json();
    let issue = &list["projects"][0]["issues"][0];
    assert_eq!(issue["key"], "MOIRA-9");
    assert_eq!(issue["state"], "In Progress");
}

/// Projects that share an Issue Start it in the same way, unless the config says otherwise.
#[test]
fn several_projects_have_to_start_the_issue_alike() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    share_the_scope(&sandbox);
    let args = [
        "start",
        "MOIRA-9",
        "--project",
        "moira",
        "--project",
        "other",
        "--json",
    ];

    let run = sandbox.moira(&args);
    assert_eq!(run.json()["project"], "moira");
    assert_eq!(orbit.take_changes().len(), 1);

    let config = sandbox.read_config();
    // The table of the other Project is the last one.
    sandbox.config(&format!("{config}start_state = \"In Review\"\n"));
    let (kind, message) = error(&sandbox.moira(&args));
    assert_eq!(kind, "usage");
    assert_eq!(
        message,
        "moira, other share MOIRA-9 and Start it differently: make its Worktree to choose one \
         of them"
    );
    assert!(orbit.take_changes().is_empty());
}

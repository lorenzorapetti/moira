//! How moira treats `state.json`, whatever the command.

use std::fs::{self, File};
use std::time::{Duration, Instant};

use crate::sandbox::Sandbox;

/// Writes this `state.json`, runs moira in a repo it would register, checks
/// that the file is untouched and returns the error's kind and message.
fn error_with(state: &str) -> (String, String) {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    fs::create_dir(sandbox.dir("state/moira")).unwrap();
    let file = sandbox.dir("state/moira/state.json");
    fs::write(&file, state).unwrap();

    let run = sandbox.moira_in("home/moira", &["list", "--json"]);

    assert_eq!(run.code, Some(1), "{run:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), state);
    let error = &run.json()["error"];
    let message = error["message"].as_str().unwrap();
    assert!(message.contains(file.to_str().unwrap()), "{message}");
    (
        error["kind"].as_str().unwrap().to_owned(),
        message.to_owned(),
    )
}

#[test]
fn a_damaged_state_stops_moira_and_is_left_untouched() {
    for state in [
        "",
        "{",
        "[]",
        r#"{"projects": {}}"#,
        r#"{"version": 0, "projects": {}}"#,
        r#"{"version": 1}"#,
        // Writing it back would lose what moira doesn't know.
        r#"{"version": 1, "projects": {"/repo": {"color": "red"}}}"#,
    ] {
        let (kind, message) = error_with(state);
        assert_eq!(kind, "state_failed", "{state}: {message}");
    }
}

#[test]
fn a_state_from_a_newer_moira_is_too_new() {
    let (kind, message) = error_with(r#"{"version": 2, "projects": [], "more": true}"#);

    assert_eq!(kind, "state_too_new");
    assert!(message.contains("state.json.v1.bak"), "{message}");
    assert!(message.contains("loses"), "{message}");
}

#[test]
fn a_locked_state_is_busy_after_2_seconds_for_writers_only() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/old");
    sandbox.repo("home/new");
    sandbox.moira_in("home/old", &["list"]);
    let before = fs::read_to_string(sandbox.dir("state/moira/state.json")).unwrap();
    let lock = File::open(sandbox.dir("state/moira/state.lock")).unwrap();
    lock.lock().unwrap();

    // Nothing to change, so nothing to wait for.
    let run = sandbox.moira_in("home/old", &["list", "--json"]);
    assert_eq!(run.code, Some(0), "{run:?}");

    let start = Instant::now();
    let run = sandbox.moira_in("home/new", &["list", "--json"]);
    let took = start.elapsed();
    assert_eq!(run.json()["error"]["kind"], "state_busy");
    assert_eq!(run.code, Some(1));
    assert!(took >= Duration::from_secs(2), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    let after = fs::read_to_string(sandbox.dir("state/moira/state.json")).unwrap();
    assert_eq!(after, before);

    lock.unlock().unwrap();
    let run = sandbox.moira_in("home/new", &["list", "--json"]);
    assert_eq!(run.json()["projects"].as_array().unwrap().len(), 2);
}

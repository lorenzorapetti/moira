//! `moira tab` and `moira session`: the records of a Project's Tabs and session.

use serde_json::json;

use crate::sandbox::{Run, Sandbox};

/// A sandbox with the repo `home/moira` and a running Rex.
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.rex_service("active");
    sandbox
}

#[test]
fn a_worktree_can_have_several_tabs() {
    let sandbox = sandbox();
    let record = |window| {
        sandbox.moira_in(
            "home/moira",
            &["tab", "record", "feature", "--window", window, "--json"],
        )
    };

    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let run = record("window:1");
    assert_eq!(
        run.json(),
        json!({
            "project": "moira",
            "project_path": sandbox.path("home/moira"),
            "branch": "feature",
            "window_id": "window:1",
        })
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));

    sandbox.rex_finds(&[
        ("window:2", Some("session:b")),
        ("window:1", Some("session:a")),
    ]);
    assert_eq!(record("window:2").code, Some(0));
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"tabs": ["window:1", "window:2"]}}})
    );
}

#[test]
fn a_closed_tab_is_dropped_only_when_another_one_is_recorded() {
    let sandbox = sandbox();
    let record = |branch, window| {
        let args = ["tab", "record", branch, "--window", window, "--json"];
        let run = sandbox.moira_in("home/moira", &args);
        assert_eq!(run.code, Some(0), "{run:?}");
    };
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    record("feature", "window:1");
    sandbox.rex_finds(&[
        ("window:2", Some("session:a")),
        ("window:1", Some("session:a")),
    ]);
    record("feature", "window:2");

    // `window:1` closes, but neither of these records another Tab of its Worktree.
    record("feature", "window:2");
    sandbox.rex_finds(&[("window:3", Some("session:a"))]);
    record("other", "window:3");
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {
            "feature": {"tabs": ["window:1", "window:2"]},
            "other": {"tabs": ["window:3"]},
        }})
    );

    sandbox.rex_finds(&[
        ("window:4", Some("session:a")),
        ("window:1", None),
        ("window:2", Some("session:a")),
    ]);
    record("feature", "window:4");
    assert_eq!(
        sandbox.state_of("home/moira")["worktrees"]["feature"],
        json!({"tabs": ["window:2", "window:4"]})
    );
}

#[test]
fn a_tab_recorded_for_another_worktree_leaves_the_one_it_was_in() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);

    for branch in ["other", "feature"] {
        let args = ["tab", "record", branch, "--window=window:1"];
        assert_eq!(sandbox.moira_in("home/moira", &args).code, Some(0));
    }

    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"tabs": ["window:1"]}}})
    );
}

#[test]
fn a_window_rex_does_not_have_is_not_recorded() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("window:1", None)]);

    let run = sandbox.moira_in(
        "home/moira",
        &["tab", "record", "feature", "--window", "window:1", "--json"],
    );

    assert_eq!(
        run.json(),
        json!({"error": {"kind": "usage", "message": "Rex has no window window:1"}})
    );
    assert_eq!(run.code, Some(2));
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn only_full_ids_are_accepted() {
    let sandbox = sandbox();
    for args in [
        ["tab", "record", "feature", "--window=2"].as_slice(),
        &["tab", "record", "feature", "--window=window:"],
        &["session", "record", "work"],
        &["session", "use", "window:1"],
    ] {
        let run = sandbox.moira_in("home/moira", &[args, &["--json"]].concat());

        let error = &run.json()["error"];
        assert_eq!(error["kind"], "usage");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("a full ID starts with"), "{message}");
        assert_eq!(run.code, Some(2));
    }
    assert!(sandbox.calls().is_empty());
}

#[test]
fn project_chooses_the_project_of_a_record() {
    let sandbox = sandbox();
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);

    for args in [
        ["tab", "record", "feature", "--window=window:1"].as_slice(),
        &["session", "record", "session:a"],
    ] {
        let run = sandbox.moira(&[args, &["--project", "moira"]].concat());
        assert_eq!(run.code, Some(0), "{run:?}");
    }

    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({
            "session_id": "session:a",
            "worktrees": {"feature": {"tabs": ["window:1"]}},
        })
    );
}

/// Runs `moira session <command> <id>`.
fn session(sandbox: &Sandbox, command: &str, id: &str) -> Run {
    sandbox.moira_in("home/moira", &["session", command, id, "--json"])
}

/// What it says when this is the Project's session in the end.
fn session_is(sandbox: &Sandbox, id: &str) -> serde_json::Value {
    json!({
        "project": "moira",
        "project_path": sandbox.path("home/moira"),
        "session_id": id,
    })
}

#[test]
fn session_record_never_replaces_a_living_session() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);
    let run = session(&sandbox, "record", "session:a");
    assert_eq!(run.json(), session_is(&sandbox, "session:a"));
    assert_eq!(run.code, Some(0));

    // The caller learns which session to use instead.
    sandbox.rex_finds(&[
        ("session:b", Some("session:b")),
        ("session:a", Some("session:a")),
    ]);
    let run = session(&sandbox, "record", "session:b");
    assert_eq!(run.json(), session_is(&sandbox, "session:a"));
    assert_eq!(run.code, Some(0));
    assert_eq!(sandbox.state_of("home/moira")["session_id"], "session:a");

    // Now `session:a` is gone.
    sandbox.rex_finds(&[("session:b", Some("session:b")), ("session:a", None)]);
    let run = session(&sandbox, "record", "session:b");
    assert_eq!(run.json(), session_is(&sandbox, "session:b"));
    assert_eq!(sandbox.state_of("home/moira")["session_id"], "session:b");
}

#[test]
fn session_use_replaces_a_living_session() {
    let sandbox = sandbox();
    for id in ["session:a", "session:b"] {
        sandbox.rex_finds(&[(id, Some(id))]);
        let run = session(&sandbox, "use", id);
        assert_eq!(run.json(), session_is(&sandbox, id));
        assert_eq!(run.code, Some(0));
        assert_eq!(sandbox.state_of("home/moira")["session_id"], id);
    }
}

#[test]
fn a_session_rex_does_not_have_is_neither_recorded_nor_used() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("session:gone", None)]);
    for command in ["record", "use"] {
        let run = session(&sandbox, command, "session:gone");
        assert_eq!(
            run.json(),
            json!({"error": {"kind": "usage", "message": "Rex has no session session:gone"}})
        );
        assert_eq!(run.code, Some(2));
    }
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn without_rex_a_session_stays_as_it_was() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);
    session(&sandbox, "use", "session:a");
    sandbox.rex_service("inactive");

    for command in ["record", "use"] {
        let run = session(&sandbox, command, "session:b");
        assert_eq!(run.json()["error"]["kind"], "rex_unavailable");
        assert_eq!(run.code, Some(1));
    }
    assert_eq!(sandbox.state_of("home/moira")["session_id"], "session:a");
}

#[test]
fn says_in_words_what_is_recorded() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);

    for (args, said) in [
        (
            ["tab", "record", "feature", "--window=window:1"].as_slice(),
            "window:1 is a Tab of feature\n",
        ),
        (&["session", "use", "session:a"], "moira uses session:a\n"),
    ] {
        let run = sandbox.moira_in("home/moira", args);
        assert_eq!(run.stdout, said);
        assert_eq!(run.stderr, "");
        assert_eq!(run.code, Some(0));
    }
}

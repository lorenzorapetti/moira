//! `moira forget`: dropping the records of a removed Worktree, for the hook of worktrunk.

use serde_json::{Value, json};

use crate::http::Orbit;
use crate::sandbox::{Run, Sandbox, close_windows, error, read_panes, sandbox};

/// A sandbox whose Project has the Worktree `feature` with an Issue Link and a Tab.
fn with_records() -> Sandbox {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "feature");
    let link = ["link", "MOIRA-3", "--branch", "feature"];
    assert_eq!(sandbox.moira_in("home/moira", &link).code, Some(0));
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let record = ["tab", "record", "feature", "--window", "window:1"];
    assert_eq!(sandbox.moira_in("home/moira", &record).code, Some(0));
    sandbox
}

fn git(sandbox: &Sandbox, args: &[&str]) {
    sandbox.run_in("home/moira", "git", args);
}

fn remove_worktree(sandbox: &Sandbox) {
    git(
        sandbox,
        &["worktree", "remove", "--force", "../moira.feature"],
    );
}

fn forget(sandbox: &Sandbox, args: &[&str]) -> Run {
    let args = [&["forget", "feature", "--json"], args].concat();
    sandbox.moira_in("home/moira", &args)
}

/// What it says it forgot and closed.
fn forgotten(run: &Run) -> Value {
    assert_eq!(run.code, Some(0), "{run:?}");
    let json = run.json();
    json!([
        json["tabs"],
        json["issue"],
        json["closed_tabs"],
        json["warnings"]
    ])
}

#[test]
fn forgets_the_tabs_and_keeps_the_link_while_there_is_a_branch() {
    let sandbox = with_records();
    remove_worktree(&sandbox);

    let run = forget(&sandbox, &[]);

    assert_eq!(
        run.json(),
        json!({
            "project": "moira",
            "project_path": sandbox.path("home/moira"),
            "branch": "feature",
            "has_worktree": false,
            "tabs": ["window:1"],
            "issue": null,
            "closed_tabs": [],
            "warnings": [],
        })
    );
    assert_eq!(run.stderr, "");
    let state = json!({"worktrees": {"feature": {"issue": "MOIRA-3"}}});
    assert_eq!(sandbox.state_of("home/moira"), state);
    // Doing it again is fine too.
    assert_eq!(forgotten(&forget(&sandbox, &[])), json!([[], null, [], []]));

    git(&sandbox, &["branch", "-D", "feature"]);
    let run = forget(&sandbox, &[]);
    assert_eq!(forgotten(&run), json!([[], "MOIRA-3", [], []]));
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
    let run = sandbox.moira_in("home/moira", &["forget", "feature"]);
    assert_eq!(run.stdout, "Nothing to forget about feature in moira\n");
    assert_eq!(run.code, Some(0));
}

#[test]
fn unlink_forgets_the_link_of_a_branch_that_is_still_there() {
    let sandbox = with_records();
    remove_worktree(&sandbox);
    let run = sandbox.moira_in("home/moira", &["forget", "feature", "--unlink"]);
    let shown = "Forgot 1 Tab and the link to MOIRA-3 of feature in moira\n";
    assert_eq!(run.stdout, shown);
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_late_forget_does_nothing_if_the_branch_has_a_worktree_again() {
    let sandbox = with_records();
    let state = sandbox.state_of("home/moira");

    let run = forget(&sandbox, &["--unlink", "--close-tab"]);

    assert_eq!(run.json()["has_worktree"], true);
    assert_eq!(forgotten(&run), json!([[], null, [], []]));
    assert_eq!(sandbox.state_of("home/moira"), state);
}

#[test]
fn a_branch_in_the_main_worktree_has_no_worktree_again() {
    let sandbox = with_records();
    remove_worktree(&sandbox);
    git(&sandbox, &["checkout", "--quiet", "feature"]);
    let run = forget(&sandbox, &[]);
    assert_eq!(run.json()["has_worktree"], false);
    assert_eq!(forgotten(&run), json!([["window:1"], null, [], []]));
}

#[test]
fn in_a_bare_repo_the_default_branch_can_have_a_worktree_again() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/source");
    let clone = ["clone", "--quiet", "--bare", "source", "bare"];
    sandbox.run_in("home", "git", &clone);
    let add = ["worktree", "add", "--quiet", "../main", "main"];
    sandbox.run_in("home/bare", "git", &add);
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let record = ["tab", "record", "main", "--window", "window:1"];
    assert_eq!(sandbox.moira_in("home/main", &record).code, Some(0));
    let state = sandbox.state_of("home/bare");

    let run = sandbox.moira_in("home/main", &["forget", "main", "--json"]);

    assert_eq!(run.json()["has_worktree"], true, "{run:?}");
    assert_eq!(sandbox.state_of("home/bare"), state);
}

#[test]
fn close_tab_closes_the_tabs_of_the_removed_worktree() {
    // Where the shell in the Tab is by then.
    for (folder, closes) in [
        ("home/moira.feature", true),
        ("home/moira.feature (deleted)", true),
        ("home/moira/.git/wt/trash/moira.feature-1", true),
        ("home/moira", false),
    ] {
        let sandbox = with_records();
        remove_worktree(&sandbox);
        std::fs::create_dir_all(sandbox.dir("home/moira/.git/wt/trash/moira.feature-1")).unwrap();
        let folder = sandbox.path(folder);
        let panes = json!([{"block_id": "block:1", "folder": folder}]);
        sandbox.rex_panes(&["window:1"], &[("window:1", panes)]);
        sandbox.reply(&close_windows(&["window:1"]), "echo '{}'");

        let run = forget(&sandbox, &["--close-tab"]);

        let expected = if closes {
            json!([["window:1"], null, ["window:1"], []])
        } else {
            let stays = format!("window:1 stays open: it also has a pane in {folder}");
            json!([["window:1"], null, [], [stays]])
        };
        assert_eq!(forgotten(&run), expected, "{folder}");
    }
}

#[test]
fn records_go_even_if_the_tabs_cannot_be_closed() {
    let sandbox = with_records();
    remove_worktree(&sandbox);
    sandbox.reply(&read_panes(&["window:1"]), "echo boom >&2; exit 1");
    let run = forget(&sandbox, &["--close-tab"]);
    assert_eq!(run.json()["tabs"], json!(["window:1"]));
    assert!(run.stderr.contains("can't close window:1: "), "{run:?}");
    assert_eq!(run.code, Some(0));

    let sandbox = with_records();
    remove_worktree(&sandbox);
    // It is closed with the server.
    sandbox.rex_service("inactive");
    let run = forget(&sandbox, &["--close-tab"]);
    assert_eq!(forgotten(&run), json!([["window:1"], null, [], []]));

    // It stops just before the Tab is closed.
    let sandbox = with_records();
    remove_worktree(&sandbox);
    sandbox.rex_panes(&["window:1"], &[("window:1", json!([]))]);
    sandbox.reply(&close_windows(&["window:1"]), "exit 4");
    let run = forget(&sandbox, &["--close-tab"]);
    assert_eq!(forgotten(&run), json!([["window:1"], null, [], []]));
}

#[test]
fn a_tab_that_cannot_be_closed_does_not_hide_the_others() {
    let sandbox = with_records();
    sandbox.rex_finds(&[
        ("window:2", Some("session:a")),
        ("window:1", Some("session:a")),
    ]);
    let record = ["tab", "record", "feature", "--window", "window:2"];
    assert_eq!(sandbox.moira_in("home/moira", &record).code, Some(0));
    remove_worktree(&sandbox);
    let windows = ["window:1", "window:2"];
    sandbox.rex_panes(&windows, &windows.map(|window| (window, json!([]))));
    let failed = json!({"failed": [{"window_id": "window:1", "reason": "boom"}]});
    sandbox.reply(&close_windows(&windows), &format!("echo '{failed}'"));

    let run = forget(&sandbox, &["--close-tab"]);

    let expected = json!([windows, null, ["window:2"], ["can't close window:1: boom"]]);
    assert_eq!(forgotten(&run), expected);
}

#[test]
fn waits_for_a_wt_that_is_slow_after_a_fetch() {
    let mut sandbox = with_records();
    remove_worktree(&sandbox);
    sandbox.stub_wt_list("sleep 2.5; echo '{\"schema\": 2, \"items\": []}'");
    let expected = json!([["window:1"], null, [], []]);
    assert_eq!(forgotten(&forget(&sandbox, &[])), expected);
}

#[test]
fn a_repo_that_is_no_project_has_nothing_to_forget() {
    let sandbox = with_records();
    sandbox.repo("home/other");
    let other = sandbox.path("home/other");
    let run = forget(&sandbox, &["--project", &other]);
    assert_eq!(run.json()["project_path"], json!(other));
    assert_eq!(forgotten(&run), json!([[], null, [], []]));
    assert_eq!(sandbox.state_of("home/other"), Value::Null);

    let run = forget(&sandbox, &["--project", "nothing"]);
    assert_eq!(error(&run).0, "not_a_project");
    let run = sandbox.moira_in("home/moira", &["forget", "a..b", "--json"]);
    assert_eq!(error(&run).0, "usage");
}

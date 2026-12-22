//! The Projects the config names, and `moira session link`, which finds the session
//! of a Project by the folders of its panes.

use std::fs;

use serde_json::{Value, json};

use crate::http::Orbit;
use crate::sandbox::{Run, Sandbox, assert_refreshed, read_windows, refresh};

/// The config names these folders as Projects.
fn name_projects(sandbox: &Sandbox, folders: &[&str]) {
    let tables = folders.iter().map(|folder| table(sandbox, folder));
    sandbox.config(&tables.collect::<String>());
}

fn table(sandbox: &Sandbox, folder: &str) -> String {
    format!("[project.{:?}]\n", sandbox.path(folder))
}

/// The paths of the Projects `moira list` shows.
fn listed_paths(run: &Run) -> Vec<Value> {
    let listed = run.json();
    let projects = listed["projects"].as_array().unwrap().iter();
    projects.map(|project| project["path"].clone()).collect()
}

/// It fails on any call of Rex.
#[test]
fn the_config_names_projects_without_a_visit() {
    let sandbox = Sandbox::new();
    for repo in ["home/one", "home/two", "home/unnamed"] {
        sandbox.repo(repo);
    }
    let private = table(&sandbox, "home/two");
    fs::write(sandbox.dir("config/moira/private.toml"), private).unwrap();
    let tables = table(&sandbox, "home/one") + &table(&sandbox, "home/gone");
    sandbox.config(&format!("include = [\"private.toml\"]\n{tables}"));

    let run = sandbox.moira(&["list", "--json"]);

    let paths = ["home/one", "home/two"].map(|repo| json!(sandbox.path(repo)));
    assert_eq!(listed_paths(&run), paths);
    assert_eq!(run.code, Some(0));
    assert_eq!(run.stderr.lines().count(), 1, "{run:?}");
    assert!(run.stderr.contains("this path doesn't exist"), "{run:?}");
    assert_eq!(sandbox.state_of("home/one"), json!({}));
    assert_eq!(sandbox.state_of("home/gone"), Value::Null);
}

#[test]
fn a_folder_that_is_no_main_worktree_does_not_become_a_project() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    for folder in ["home/plain", "home/moira/src"] {
        fs::create_dir(sandbox.dir(folder)).unwrap();
    }
    let folders = ["home/moira.feature", "home/moira/src", "home/plain"];
    name_projects(&sandbox, &folders);

    let run = sandbox.moira(&["list", "--json"]);

    assert!(listed_paths(&run).is_empty(), "{run:?}");
    let warnings = folders.map(|folder| {
        let path = sandbox.path(folder);
        format!(
            "warning: the config names {path}, which isn't the main worktree of a git repo, \
             so it isn't a Project\n"
        )
    });
    assert_eq!(run.stderr, warnings.concat());
}

/// A refresh never writes the state.
#[test]
fn a_refresh_knows_a_project_nothing_registered_yet() {
    let orbit = Orbit::start();
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);

    assert_refreshed(&refresh(&sandbox), "orbit", &[]);
    assert!(!sandbox.dir("state/moira/state.json").exists());
}

#[test]
fn start_knows_a_project_nothing_registered_yet() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);

    let run = sandbox.moira(&["start", "MOIRA-9"]);

    assert_eq!(run.code, Some(0), "{run:?}");
}

/// A sandbox with a running Rex and the Project `home/moira` with a Worktree, which
/// only the config names. `home/other` is just a repo.
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    for repo in ["home/moira", "home/other"] {
        sandbox.repo(repo);
    }
    sandbox.worktree("home/moira", "feature");
    name_projects(&sandbox, &["home/moira"]);
    sandbox.rex_service("active");
    sandbox
}

fn link(sandbox: &Sandbox) -> Run {
    sandbox.moira(&["session", "link", "--project=moira", "--json"])
}

/// Rex has a tab in each of these sessions, with panes in these folders.
fn rex_has(sandbox: &Sandbox, tabs: &[(&str, &[&str])]) {
    let ids: Vec<String> = (1..=tabs.len()).map(|n| format!("window:{n}")).collect();
    let windows: Vec<_> = ids
        .iter()
        .zip(tabs)
        .map(|(id, (session, folders))| (id.as_str(), *session, *folders))
        .collect();
    sandbox.rex_windows(&json!({}), &windows);
}

#[track_caller]
fn assert_linked(sandbox: &Sandbox, session: Option<&str>, likely: &[&str]) {
    let run = link(sandbox);
    assert_eq!(
        run.json(),
        json!({
            "project": "moira",
            "project_path": sandbox.path("home/moira"),
            "session_id": session,
            "likely": likely,
        })
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn the_only_session_with_all_its_panes_in_the_project_is_linked() {
    let sandbox = sandbox();
    rex_has(
        &sandbox,
        &[
            ("session:mixed", &["home/moira", "home/other"]),
            ("session:a", &["home/moira"]),
            ("session:other", &["home/other"]),
            ("session:a", &["home/moira.feature", "home/moira/.git"]),
            ("session:none", &["home"]),
        ],
    );

    assert_linked(&sandbox, Some("session:a"), &[]);

    let state = sandbox.state_of("home/moira");
    assert_eq!(state, json!({"session_id": "session:a"}));
    // A pane in it doesn't make a repo a Project.
    assert_eq!(sandbox.state_of("home/other"), Value::Null);
}

#[test]
fn with_several_matches_or_none_the_likely_ones_are_named() {
    let sandbox = sandbox();
    let mixed: (&str, &[&str]) = ("session:mixed", &["home/other", "home/moira"]);
    let other: (&str, &[&str]) = ("session:other", &["home/other"]);
    rex_has(
        &sandbox,
        &[
            other,
            mixed,
            ("session:a", &["home/moira"]),
            ("session:b", &["home/moira.feature"]),
        ],
    );
    assert_linked(&sandbox, None, &["session:a", "session:b", "session:mixed"]);

    rex_has(&sandbox, &[other, mixed]);
    assert_linked(&sandbox, None, &["session:mixed"]);

    rex_has(&sandbox, &[]);
    assert_linked(&sandbox, None, &[]);
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

/// Such as one on another machine.
#[test]
fn a_session_with_a_pane_in_an_unknown_folder_is_only_likely() {
    let sandbox = sandbox();
    let tabs = json!({"tabs": [
        {
            "window_id": "window:1",
            "session_id": "session:a",
            "folders": [sandbox.path("home/moira")],
        },
        {"window_id": "window:2", "session_id": "session:a", "has_unknown": true},
    ]});
    sandbox.reply(&read_windows(&json!({})), &format!("echo '{tabs}'"));

    assert_linked(&sandbox, None, &["session:a"]);

    rex_has(&sandbox, &[("session:a", &["home/moira", "home/deleted"])]);
    assert_linked(&sandbox, None, &["session:a"]);
}

#[test]
fn a_nested_repo_is_told_apart_from_the_one_around_it() {
    let sandbox = sandbox();
    sandbox.repo("home/moira/nested");
    name_projects(&sandbox, &["home/moira", "home/moira/nested"]);
    rex_has(
        &sandbox,
        &[
            ("session:nested", &["home/moira/nested"]),
            ("session:a", &["home/moira"]),
        ],
    );

    assert_linked(&sandbox, Some("session:a"), &[]);
    let run = sandbox.moira(&["session", "link", "--project=nested", "--json"]);
    assert_eq!(run.json()["session_id"], "session:nested");
}

#[test]
fn a_living_session_stays_and_a_gone_one_is_replaced() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("session:chosen", Some("session:chosen"))]);
    sandbox.moira(&["session", "use", "session:chosen", "--project=moira"]);
    rex_has(&sandbox, &[("session:a", &["home/moira"])]);

    assert_linked(&sandbox, Some("session:chosen"), &[]);

    sandbox.rex_finds(&[("session:chosen", None)]);
    assert_linked(&sandbox, Some("session:a"), &[]);
}

#[test]
fn a_session_of_another_project_is_not_shared_without_asking() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);
    sandbox.moira_in("home/other", &["session", "use", "session:a"]);
    rex_has(&sandbox, &[("session:a", &["home/moira"])]);

    assert_linked(&sandbox, None, &["session:a"]);
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn linking_never_starts_rex() {
    let sandbox = sandbox();
    sandbox.rex_service("inactive");

    let run = link(&sandbox);

    assert_eq!(run.json()["error"]["kind"], "rex_unavailable");
    assert_eq!(run.code, Some(1));
    assert!(sandbox.rex_calls().is_empty());
}

#[test]
fn says_in_words_what_was_linked() {
    let sandbox = sandbox();
    let args = ["session", "link", "--project=moira"];
    rex_has(&sandbox, &[]);
    let unclear = "moira has no session: not exactly one free session has all its panes in it\n";
    assert_eq!(sandbox.moira(&args).stdout, unclear);

    rex_has(&sandbox, &[("session:a", &["home/moira"])]);
    assert_eq!(sandbox.moira(&args).stdout, "moira uses session:a\n");
}

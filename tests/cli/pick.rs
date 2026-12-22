//! `moira_pick`, the picker of the Rex plugin, run as in `plugin.rs`.

use std::fs;
use std::time::Duration;

use serde_json::{Value, json};

use crate::http::Orbit;
use crate::plugin::{Scenario, sessions};

/// What the palette says while every source is fine.
const PLACEHOLDER: &str = "Worktree, Issue, Project or folder";

/// The user presses the key of the picker and answers with these.
fn scenario(answers: &[&str]) -> Scenario {
    let mut scenario = Scenario::new();
    scenario.action = "moira_pick";
    scenario.args = json!({});
    scenario.answers = answers.iter().map(|answer| json!(answer)).collect();
    scenario.replies["session.list"] = sessions();
    scenario
}

fn cancelled() -> Vec<Value> {
    vec![json!({"none": "cancelled"})]
}

/// The user goes to the session, and to this window in it.
fn select(session: &str, window: Option<&str>) -> Value {
    let mut args = json!({"session_id": session});
    if let Some(window) = window {
        args["window_id"] = window.into();
    }
    json!({"queue": "session.select", "args": args})
}

#[test]
fn it_lists_worktrees_issues_without_one_projects_and_folders() {
    let orbit = Orbit::start();
    let mut scenario = scenario(&[]);
    let sandbox = &scenario.sandbox;
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    // It has MOIRA-6, so only MOIRA-9 has none.
    sandbox.worktree("home/moira", "moira-6-model");
    sandbox.repo("home/api");
    sandbox.worktree("home/api", "fix");
    sandbox.moira_in("home/api", &["list"]);
    sandbox.repo("home/new");
    for folder in ["home/new", "home/moira"] {
        sandbox.visit(folder);
    }
    scenario.moira(&["list"]);
    scenario.moira(&["refresh"]);
    scenario.answers = cancelled();

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result, Value::Null);
    assert_eq!(
        outcome.did,
        [json!({"pick": {
            "title": "Go to",
            "placeholder": PLACEHOLDER,
            "items": [
                {"id": "1", "title": "fix", "icon": "branch", "detail": "api"},
                {
                    "id": "2",
                    "title": "moira-6-model",
                    "subtitle": "MOIRA-6 (guess)  Domain model",
                    "icon": "branch",
                    "detail": "moira",
                },
                {
                    "id": "3",
                    "title": "MOIRA-9  Write the guide",
                    "subtitle": "Todo",
                    "icon": "document",
                    "detail": "moira",
                },
                {"id": "4", "title": "api", "subtitle": "~/api", "icon": "terminal", "detail": "Project"},
                {"id": "5", "title": "moira", "subtitle": "~/moira", "icon": "terminal", "detail": "Project"},
                {"id": "6", "title": "new", "subtitle": "~/new", "icon": "folder", "detail": "new Project"},
            ],
        }})]
    );
    assert_eq!(scenario.sandbox.state_of("home/new"), Value::Null);
}

#[test]
fn a_worktree_goes_to_its_tab_and_an_issue_gets_both() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let mut scenario = scenario(&["1"]).with_session("session:a");
    let sandbox = &scenario.sandbox;
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    sandbox.worktree("home/moira", "feature");
    scenario.moira(&["tab", "record", "feature", "--window", "window:old"]);
    scenario.moira(&["refresh"]);
    let a = Some("session:a");
    scenario
        .sandbox
        .rex_finds(&[("window:old", a), ("session:a", a)]);

    let outcome = scenario.run();
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.queued(), [&select("session:a", Some("window:old"))]);
    assert_eq!(outcome.result["branch"], "feature");

    scenario.answers = vec!["2".into()];
    let outcome = scenario.run();
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.queued(), [&select("session:a", Some("window:new"))]);
    let state = scenario.sandbox.state_of("home/moira");
    let branch = outcome.result["branch"].as_str().unwrap();
    assert_eq!(
        state["worktrees"][branch],
        json!({"issue": "MOIRA-9", "tabs": ["window:new"]})
    );
    // It was Started.
    assert_eq!(orbit.take_changes().len(), 1);
}

/// The user chose a Worktree and named no Issue.
#[test]
fn a_worktree_named_like_a_key_does_not_become_the_issues() {
    let orbit = Orbit::start();
    let scenario = scenario(&["1"]).with_session("session:a");
    let sandbox = &scenario.sandbox;
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    sandbox.worktree("home/moira", "moira-6");
    let a = Some("session:a");
    sandbox.rex_finds(&[("session:a", a)]);
    scenario.moira(&["refresh"]);
    orbit.server.take_requests();

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    let item = &outcome.questions()[0]["items"][0];
    assert_eq!(item["subtitle"], "MOIRA-6 (guess)  Domain model");
    assert_eq!(outcome.queued(), [&select("session:a", Some("window:new"))]);
    let state = scenario.sandbox.state_of("home/moira");
    assert_eq!(
        state["worktrees"]["moira-6"],
        json!({"tabs": ["window:new"]})
    );
    assert_eq!(orbit.server.take_paths(), [""; 0]);
}

#[test]
fn an_issue_with_a_worktree_in_another_project_is_left_out() {
    let orbit = Orbit::start();
    let mut scenario = scenario(&[]);
    let sandbox = &scenario.sandbox;
    sandbox.repo("home/web");
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    let web = sandbox.path("home/web");
    let config = sandbox.read_config();
    sandbox.config(&format!(
        "{config}[project.{web:?}]\naccount = \"lab\"\nscope = [\"MOIRA\"]\n"
    ));
    sandbox.worktree("home/web", "moira-9-guide");
    sandbox.moira_in("home/web", &["list"]);
    scenario.moira(&["list"]);
    scenario.moira(&["refresh"]);
    scenario.answers = cancelled();

    let outcome = scenario.run();

    let items = outcome.questions()[0]["items"].as_array().unwrap();
    let issues = items.iter().filter(|item| item["icon"] == "document");
    let issues: Vec<_> = issues
        .map(|item| (&item["title"], &item["detail"]))
        .collect();
    // Either Project can have the Worktree of the other one.
    let title = json!("MOIRA-6  Domain model");
    assert_eq!(issues, [(&title, &json!("moira")), (&title, &json!("web"))]);
}

#[test]
fn a_project_shows_its_session() {
    let scenario = scenario(&["1"]).with_session("session:a");

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.queued(), [&select("session:a", None)]);
    assert_eq!(
        outcome.result,
        json!({
            "project": "moira",
            "project_path": scenario.sandbox.path("home/moira"),
            "session_id": "session:a",
        })
    );
}

#[test]
fn a_project_whose_session_is_gone_is_asked_for_another() {
    let mut scenario = scenario(&["1", "session:b"]).with_session("session:a");
    let sandbox = &scenario.sandbox;
    let b = Some("session:b");
    sandbox.rex_finds(&[("session:b", b), ("session:a", None)]);
    scenario.replies["session.list"] =
        json!({"ok": {"sessions": [{"session_id": "session:b", "label": "shared"}]}});

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.questions()[1]["title"], "Session for moira");
    assert_eq!(outcome.queued(), [&select("session:b", None)]);
}

#[test]
fn a_folder_becomes_a_project_and_gets_a_session_with_a_shell() {
    let mut scenario = scenario(&["1", "new"]);
    scenario.sandbox.repo("home/new");
    scenario.sandbox.visit("home/new");
    scenario.replies["session.create"] = json!({"ok": {"session_id": "session:made"}});

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.questions()[1]["title"], "Session for new");
    let shell = json!({"block": {
        "flavor": "com.superlogical.terminal.shell",
        "options": {"cwd": scenario.sandbox.path("home/new")},
    }});
    assert_eq!(
        outcome.calls("session.create"),
        [&json!({"label": "new", "initial_windows": [{"layout": shell}]})]
    );
    assert_eq!(outcome.queued(), [&select("session:made", None)]);
    assert_eq!(
        scenario.sandbox.state_of("home/new"),
        json!({"session_id": "session:made"})
    );
}

#[test]
fn a_folder_stays_a_project_when_the_session_question_is_cancelled() {
    let mut scenario = scenario(&["1"]);
    scenario.sandbox.repo("home/new");
    scenario.sandbox.visit("home/new");
    scenario.answers.extend(cancelled());

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result, Value::Null);
    assert!(outcome.queued().is_empty());
    assert_eq!(scenario.sandbox.state_of("home/new"), json!({}));
}

#[test]
fn sources_that_are_old_failing_or_never_fetched_are_noted() {
    let orbit = Orbit::start();
    let mut scenario = scenario(&[]);
    let sandbox = &scenario.sandbox;
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    scenario.moira(&["list"]);
    scenario.answers = cancelled();
    let placeholder = |scenario: &Scenario| {
        let outcome = scenario.run();
        outcome.questions()[0]["placeholder"].clone()
    };

    let noted = |note: &str| json!(format!("{PLACEHOLDER} ({note})"));
    assert_eq!(placeholder(&scenario), noted("lab: never fetched"));

    scenario.moira(&["refresh"]);
    scenario.sandbox.time_passes(Duration::from_secs(9 * 60));
    assert_eq!(placeholder(&scenario), PLACEHOLDER);

    scenario.sandbox.time_passes(Duration::from_secs(3 * 60));
    assert_eq!(placeholder(&scenario), noted("lab: 12 min old"));

    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    scenario.moira(&["refresh"]);
    assert_eq!(placeholder(&scenario), noted("lab: failing, 12 min old"));

    scenario
        .sandbox
        .time_passes(Duration::from_secs(2 * 60 * 60));
    assert_eq!(placeholder(&scenario), noted("lab: failing, 2 h old"));
}

#[test]
fn a_failing_wt_is_noted() {
    let mut scenario = scenario(&[]);
    scenario.sandbox.repo("home/api");
    scenario.sandbox.moira_in("home/api", &["list"]);
    scenario.moira(&["list"]);
    scenario.answers = cancelled();
    let placeholder = |scenario: &Scenario| {
        let outcome = scenario.run();
        outcome.questions()[0]["placeholder"].clone()
    };

    let works = r#"echo '{"schema": 2, "items": []}'"#;
    let script = format!("case $* in */api\\ *) exit 1;; *) {works};; esac");
    scenario.sandbox.stub_wt_list(&script);
    assert_eq!(
        placeholder(&scenario),
        format!("{PLACEHOLDER} (wt: failing for api)")
    );

    scenario.sandbox.stub_wt("broken");
    assert_eq!(
        placeholder(&scenario),
        format!("{PLACEHOLDER} (wt: failing)")
    );
}

#[test]
fn a_missing_project_has_no_issues_and_gets_no_session() {
    let orbit = Orbit::start();
    let mut scenario = scenario(&[]);
    let sandbox = &scenario.sandbox;
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    scenario.moira(&["list"]);
    scenario.moira(&["refresh"]);
    let path = sandbox.path("home/moira");
    fs::remove_dir_all(sandbox.dir("home/moira")).unwrap();
    scenario.answers = vec!["1".into()];

    let outcome = scenario.run();

    assert_eq!(
        outcome.questions()[0]["items"],
        json!([{
            "id": "1",
            "title": "moira",
            "subtitle": "~/moira",
            "icon": "terminal",
            "detail": "missing Project",
        }])
    );
    assert_eq!(outcome.questions().len(), 1);
    assert_eq!(
        outcome.error(),
        format!("moira: the Project at {path} is missing")
    );
}

#[test]
fn projects_with_the_same_name_are_told_apart_by_their_path() {
    let mut scenario = scenario(&[]);
    let sandbox = &scenario.sandbox;
    for repo in ["home/one/api", "home/two/api"] {
        sandbox.repo(repo);
        sandbox.worktree(repo, "fix");
        sandbox.moira_in(repo, &["list"]);
    }
    sandbox.worktree("home/moira", "fix");
    scenario.moira(&["list"]);
    scenario.answers = cancelled();

    let outcome = scenario.run();

    let items = outcome.questions()[0]["items"].as_array().unwrap();
    let details: Vec<_> = items[..3].iter().map(|item| &item["detail"]).collect();
    assert_eq!(details, ["api, ~/one/api", "api, ~/two/api", "moira"]);
}

#[test]
fn a_worktree_with_several_living_tabs_says_how_many() {
    let mut scenario = scenario(&[]);
    let sandbox = &scenario.sandbox;
    let a = Some("session:a");
    for branch in ["one", "two"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.rex_finds(&[("window:1", a)]);
    sandbox.rex_finds(&[("window:2", a), ("window:1", a)]);
    sandbox.rex_finds(&[("window:3", a), ("window:1", a), ("window:2", a)]);
    sandbox.rex_finds(&[("window:4", a)]);
    for (branch, window) in [("one", "1"), ("one", "2"), ("one", "3"), ("two", "4")] {
        let window = format!("window:{window}");
        let run = scenario.moira(&["tab", "record", branch, "--window", &window]);
        assert_eq!(run.code, Some(0), "{run:?}");
    }
    let found = |living: [bool; 3]| {
        let status = |living| if living { "resolved" } else { "not_found" };
        let results = living.map(|living| json!({"status": status(living)}));
        json!({"ok": {"results": results}})
    };
    scenario.answers = cancelled();

    scenario.replies["target.resolve"] = found([true, false, true]);
    let outcome = scenario.run();
    // Only about the Worktree that can have several.
    assert_eq!(
        outcome.calls("target.resolve"),
        [&json!({"kinds": ["window"], "queries": ["window:1", "window:2", "window:3"]})]
    );
    let items = &outcome.questions()[0]["items"];
    assert_eq!(items[0]["detail"], "moira, 2 Tabs");
    assert_eq!(items[1]["detail"], "moira");

    scenario.replies["target.resolve"] = found([false, false, true]);
    let outcome = scenario.run();
    assert_eq!(outcome.questions()[0]["items"][0]["detail"], "moira");
}

#[test]
fn with_nothing_to_list_or_a_session_elsewhere_it_fails() {
    let mut scenario = scenario(&[]);
    // Nothing has run in the repo yet.
    assert_eq!(
        scenario.run().error(),
        "moira: there is nothing to go to yet: run moira inside a git repo to add it"
    );

    scenario.ctx["server"] = "studio".into();
    assert_eq!(
        scenario.run().error(),
        "moira: this session is on another machine, and moira only works with the local Rex"
    );
}

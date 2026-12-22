//! The Projects the config names, and `moira session link`, which finds the session
//! of a Project by the folders of its panes.

use std::fs;
use std::os::unix::fs::symlink;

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

/// The settings are under the path in the config, so the Project doesn't get them.
#[test]
fn start_and_refresh_warn_of_a_path_git_spells_differently() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    symlink(sandbox.dir("home/moira"), sandbox.dir("home/link")).unwrap();
    name_projects(&sandbox, &["home/link"]);
    let warning = format!(
        "warning: the config names {}, which git calls {}: use that\n",
        sandbox.path("home/link"),
        sandbox.path("home/moira")
    );

    for args in [&["refresh"][..], &["start", "MOIRA-9"]] {
        let run = sandbox.moira(args);
        assert!(run.stderr.starts_with(&warning), "{run:?}");
    }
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
    // As a Worktree is during a rebase.
    let detach = ["worktree", "add", "--quiet", "--detach", "../detached"];
    sandbox.run_in("home/moira", "git", &detach);
    rex_has(
        &sandbox,
        &[
            ("session:mixed", &["home/moira", "home/other"]),
            ("session:a", &["home/moira"]),
            ("session:other", &["home/other"]),
            ("session:a", &["home/moira.feature", "home/moira/.git"]),
            ("session:a", &["home/detached"]),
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

/// Runs the script that Rex runs, with a stand-in for its `rex` global.
#[test]
fn rex_tells_which_tabs_have_a_pane_without_a_known_folder() {
    let stand_in = r#"
        local function window(id, ...)
            return { window_id = id, layers = { { blocks = { ... } } } }
        end
        local here = { block_id = "here", host_id = "host:1" }
        local replies = {
            ["server.status"] = { host_id = "host:1" },
            ["session.list"] = { sessions = { { session_id = "session:a" } } },
            ["session.attach"] = { view = { windows = {
                window("window:known", here),
                window("window:ended", here, { block_id = "ended", host_id = "host:1" }),
                window("window:remote", { block_id = "here", host_id = "host:2" }),
            } } },
        }
        rex = { args = {}, call = function(method, args)
            if method ~= "block.method" then return replies[method] end
            return args.block_id == "here" and { child = { cwd = "/moira" } } or {}
        end }
    "#;
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/src/rex/tabs.lua");
    let print = format!("print(require('dkjson').encode(dofile({script:?})))");

    let output = Sandbox::new()
        .command("lua")
        .args(["-e", stand_in, "-e", &print])
        .output()
        .expect("the suite needs Lua 5.1 with dkjson: run it in `devenv shell`");

    let tab = |id, has_unknown| json!({"window_id": id, "session_id": "session:a", "has_unknown": has_unknown});
    let mut tabs = [
        tab("window:known", false),
        tab("window:ended", true),
        tab("window:remote", true),
    ];
    for tab in &mut tabs[..2] {
        tab["folders"] = json!(["/moira"]);
    }
    assert_eq!(Run::from(output).json(), json!({"tabs": tabs}));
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

    // The one moira linked stays as well.
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);
    rex_has(&sandbox, &[("session:b", &["home/moira"])]);
    assert_linked(&sandbox, Some("session:a"), &[]);
}

#[test]
fn a_session_of_another_project_is_not_shared_without_asking() {
    let sandbox = sandbox();
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);
    sandbox.moira_in("home/other", &["session", "use", "session:a"]);
    rex_has(&sandbox, &[("session:a", &["home/moira"])]);

    assert_linked(&sandbox, None, &["session:a"]);

    // Nor does it leave the other match as the only one.
    rex_has(
        &sandbox,
        &[
            ("session:a", &["home/moira"]),
            ("session:b", &["home/moira"]),
        ],
    );
    assert_linked(&sandbox, None, &["session:a", "session:b"]);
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
    let unclear = "moira has no session, and it isn't clear which one to link: \
                   choose one with `moira session use`\n";
    assert_eq!(sandbox.moira(&args).stdout, unclear);

    rex_has(&sandbox, &[("session:a", &["home/moira"])]);
    assert_eq!(sandbox.moira(&args).stdout, "moira uses session:a\n");
}

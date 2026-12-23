//! `config.toml`: what `moira config check` accepts, and what it does to
//! every other command.

use std::fs;

use serde_json::json;

use crate::sandbox::Sandbox;

/// The example of the spec. None of its paths exist in the sandbox.
const EXAMPLE: &str = r#"
[refresh]
interval = "60s"            # at least 30s, or "off"

[dashboard]
layout = "table"            # or "detail"
current_cycle = true
view_order = ["lab", "worktrees"]

[[state_category]]          # ordered; the order means "forward"
name = "Todo"
kind = "open"

[[state_category]]
name = "Review"
kind = "started"

[state_map]                 # tracker state name = category
"In Review" = "Review"

[tracker.lab]
kind = "orbit"
base_url = "https://orbit.example.com"
token_file = "/run/secrets/orbit_token"
start_state = "In Progress"
start_on_open = true
hidden_states = ["Icebox"]

[forge."github.com"]
token_command = "gh auth token"

[project."/home/me/code/moira"]
name = "moira"
account = "lab"
scope = ["MOIRA"]           # may also override start_state, start_on_open, state_map

[keys.common]
quit = "q"

[keys.dashboard]
start = "s"
"#;

#[test]
fn check_accepts_the_example_without_looking_for_its_paths() {
    let sandbox = Sandbox::without_wt();
    fs::write(sandbox.dir("home/new.toml"), EXAMPLE).unwrap();

    let run = sandbox.moira(&["config", "check", "new.toml"]);
    assert_eq!(run.stdout, "new.toml is valid\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira(&["config", "check", "new.toml", "--json"]);
    assert_eq!(run.json(), json!({"valid": true}));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn check_names_the_problem() {
    let orbit = "[tracker.lab]\nkind = \"orbit\"\nbase_url = \"https://orbit.example.com\"\n";
    let on_orbit = |rest: &str| format!("{orbit}{rest}");
    for (config, problem) in [
        // Syntax.
        ("[refresh".to_owned(), "line 1: "),
        ("[refresh]\ninterval = ".to_owned(), "line 2: "),
        // Names.
        ("\n[colors]".to_owned(), "line 2: unknown field `colors`"),
        (
            "[refresh]\nevery = 1".to_owned(),
            "line 2: unknown field `every`",
        ),
        (
            "[keys.dashbord]\nstart = \"s\"".to_owned(),
            "[keys.dashbord]: unknown screen, use one of common, dashboard, cleanup, new_worktree",
        ),
        (
            "[keys.dashboard]\nstrat = \"s\"".to_owned(),
            "[keys.dashboard]: unknown action strat, use one of ",
        ),
        (
            "[keys.common]\nstart = \"s\"".to_owned(),
            "[keys.common]: unknown action start, use one of ",
        ),
        // Duplicate keys, of TOML and of the keyboard.
        ("[refresh]\n[refresh]".to_owned(), "line 2: duplicate key"),
        (
            "[keys.dashboard]\nstart = \"z\"\nrefresh = \"z\"".to_owned(),
            "[keys.dashboard]: \"z\" is the key of both start and refresh",
        ),
        // With the built-in key of another action.
        (
            "[keys.dashboard]\nstart = \"c\"".to_owned(),
            "[keys.dashboard]: \"c\" is the key of both start and cleanup",
        ),
        // Once the common keys are merged in.
        (
            "[keys.common]\nquit = \"s\"".to_owned(),
            "[keys.dashboard]: \"s\" is the key of both quit and start",
        ),
        (
            "[keys.dashboard]\nstart = \"shift-z\"\nrefresh = \"Z\"".to_owned(),
            "[keys.dashboard]: \"Z\" is the key of both start and refresh",
        ),
        // Values.
        (
            "[keys.dashboard]\nstart = \"hyper-s\"".to_owned(),
            "line 2: \"hyper-s\" isn't a key",
        ),
        (
            "[refresh]\ninterval = \"29s\"".to_owned(),
            "line 2: the interval must be at least 30s, or \"off\"",
        ),
        (
            "[refresh]\ninterval = \"often\"".to_owned(),
            "line 2: the interval must be a time such as \"60s\" or \"5m\", or \"off\"",
        ),
        (
            "[dashboard]\nlayout = \"grid\"".to_owned(),
            "line 2: unknown variant `grid`",
        ),
        (
            "[[state_category]]\nname = \"Todo\"\nkind = \"new\"".to_owned(),
            "line 3: unknown variant `new`",
        ),
        (
            "[project.\"code/moira\"]".to_owned(),
            "line 1: this isn't an absolute path",
        ),
        (
            "[project.\"/code/moira/\"]".to_owned(),
            "line 1: write this path without needless slashes and dots",
        ),
        // References.
        (
            "[dashboard]\nview_order = [\"worktrees\", \"lab\"]".to_owned(),
            "[dashboard]: view_order: there is no [tracker.lab], and it isn't \"worktrees\"",
        ),
        (
            "[dashboard]\nview_order = [\"worktrees\", \"Worktrees\"]".to_owned(),
            "[dashboard]: view_order: \"Worktrees\" is there twice, since case is ignored",
        ),
        (
            "[state_map]\n\"In Review\" = \"Reviewing\"".to_owned(),
            "[state_map]: \"In Review\" maps to \"Reviewing\", which isn't a state_category",
        ),
        (
            "[project.\"/code/moira\"]\nforge = \"acme/shop\"".to_owned(),
            "line 2: a forge is a repository such as \"github.com/owner/name\"",
        ),
        (
            "[project.\"/code/moira\"]\nforge = \"git.example.com/acme/shop\"".to_owned(),
            "[project.\"/code/moira\"]: forge: there is no [forge.\"git.example.com\"]",
        ),
        (
            "[state_map]\nReview = \"started\"\nreview = \"done\"".to_owned(),
            "[state_map]: \"review\" is there twice, since case is ignored",
        ),
        (
            "[[state_category]]\nname = \"Todo\"\nkind = \"open\"\n\
             [[state_category]]\nname = \"todo\"\nkind = \"started\""
                .to_owned(),
            "[[state_category]]: \"todo\" is there twice, since case is ignored",
        ),
        (
            "[project.\"/moira\"]\naccount = \"lab\"".to_owned(),
            "[project.\"/moira\"]: there is no [tracker.lab]",
        ),
        (
            on_orbit("[project.\"/moira\"]\naccount = \"lab\""),
            "[project.\"/moira\"]: scope is missing",
        ),
        (
            "[project.\"/moira\"]\nscope = [\"MOIRA\"]".to_owned(),
            "[project.\"/moira\"]: scope needs an account",
        ),
        (
            "[tracker.hub]\nkind = \"github\"\n[project.\"/moira\"]\naccount = \"hub\"\n\
             scope = [\"acme/shop\", \"acme/api\"]"
                .to_owned(),
            "[project.\"/moira\"]: a GitHub scope is one repository, such as [\"owner/name\"]",
        ),
        (
            "[tracker.hub]\nkind = \"github\"\n[project.\"/moira\"]\naccount = \"hub\"\n\
             scope = [\"shop\"]"
                .to_owned(),
            "[project.\"/moira\"]: a GitHub scope is one repository, such as [\"owner/name\"]",
        ),
        (
            "[tracker.lab]\nkind = \"orbit\"".to_owned(),
            "[tracker.lab]: base_url is missing",
        ),
        (
            on_orbit("token_file = \"/token\"\ntoken_command = \"pass token\""),
            "[tracker.lab]: use either token_file or token_command",
        ),
    ] {
        let sandbox = Sandbox::without_wt();
        let file = sandbox.path("home/new.toml");
        fs::write(&file, &config).unwrap();

        let run = sandbox.moira(&["config", "check", &file, "--json"]);

        let error = &run.json()["error"];
        assert_eq!(error["kind"], "config", "{config}");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.starts_with(&format!("{file}: {problem}")),
            "{config}\n{message}"
        );
        assert_eq!(run.stderr, "");
        assert_eq!(run.code, Some(1));

        let run = sandbox.moira(&["config", "check", &file]);
        assert_eq!(run.stdout, "");
        assert_eq!(run.stderr, format!("error: {message}\n"));
        assert_eq!(run.code, Some(1));
    }
}

#[test]
fn check_does_not_repeat_a_token_written_into_the_config() {
    let sandbox = Sandbox::without_wt();
    let file = sandbox.path("home/new.toml");
    for line in [
        "token = \"hunter2\"",
        "token_file = \"hunter2\"",
        "token = hunter2",
    ] {
        fs::write(&file, format!("[tracker.lab]\nkind = \"linear\"\n{line}\n")).unwrap();

        let run = sandbox.moira(&["config", "check", &file]);

        assert_eq!(run.code, Some(1));
        assert!(run.stderr.contains("line 3: "), "{run:?}");
        assert!(!run.stderr.contains("hunter2"), "{run:?}");
    }
}

#[test]
fn check_needs_a_file_it_can_read() {
    let run = Sandbox::without_wt().moira(&["config", "check", "gone.toml", "--json"]);

    let error = &run.json()["error"];
    assert_eq!(error["kind"], "config");
    let message = error["message"].as_str().unwrap();
    assert!(message.starts_with("can't read gone.toml: "), "{message}");
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_malformed_config_stops_every_command_but_check() {
    let sandbox = Sandbox::new();
    sandbox.config("[colors]");
    sandbox.repo("home/moira");
    fs::write(sandbox.dir("home/new.toml"), "").unwrap();
    let file = sandbox.path("config/moira/config.toml");

    for command in ["list", "version"] {
        let run = sandbox.moira_in("home/moira", &[command, "--json"]);

        let error = &run.json()["error"];
        assert_eq!(error["kind"], "config");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.starts_with(&format!("{file}: line 1: ")),
            "{message}"
        );
        assert_eq!(run.code, Some(1));
    }
    assert!(!sandbox.dir("state/moira").exists());

    let run = sandbox.moira(&["config", "check", "new.toml"]);
    assert_eq!(run.code, Some(0), "{run:?}");
}

#[test]
fn a_binding_for_a_missing_path_only_warns() {
    let sandbox = Sandbox::new();
    sandbox.config("[project.\"/gone/moira\"]\n");

    let run = sandbox.moira(&["list", "--json"]);

    assert_eq!(
        run.json(),
        json!({"projects": [], "sources": [], "folders": []})
    );
    let file = sandbox.path("config/moira/config.toml");
    assert_eq!(
        run.stderr,
        format!("warning: {file}: [project.\"/gone/moira\"]: this path doesn't exist\n")
    );
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_binding_can_rename_its_project() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.config(&format!(
        "[project.\"{}\"]\nname = \"Fates\"\n",
        sandbox.path("home/moira")
    ));

    let run = sandbox.moira_in("home/moira", &["list", "--json"]);
    assert_eq!(run.json()["projects"][0]["name"], "Fates");

    let run = sandbox.moira(&["list", "--project", "Fates", "--json"]);
    assert_eq!(
        run.json()["projects"][0]["path"],
        sandbox.path("home/moira")
    );
    // Outside the home folder, where `moira` is also its path.
    let run = sandbox.moira_in("state", &["list", "--project", "moira", "--json"]);
    assert_eq!(run.json()["error"]["kind"], "not_a_project");
}

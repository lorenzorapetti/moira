//! What every command has in common: the error shape and the exit codes.

use std::fmt::Write;

use serde_json::{Value, json};

use crate::forge;
use crate::guess;
use crate::http::{Github, Linear, Orbit};
use crate::sandbox::Sandbox;

#[test]
fn a_failure_exits_1_with_its_kind() {
    let sandbox = Sandbox::without_wt();
    let message = "can't run `wt`: is worktrunk installed and on PATH?";

    let run = sandbox.moira(&["version", "--json"]);
    assert_eq!(
        run.json(),
        json!({"error": {"kind": "wt_failed", "message": message}})
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(1));

    let run = sandbox.moira(&["version"]);
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, format!("error: {message}\n"));
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_wt_without_a_readable_version_is_a_failure() {
    let run = Sandbox::with_stub_wt("next").moira(&["version", "--json"]);

    assert_eq!(
        run.json(),
        json!({"error": {
            "kind": "wt_failed",
            "message": "can't read a version in the output of `wt --version`: wt next",
        }})
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_failing_wt_is_a_failure_with_its_own_message() {
    let run = Sandbox::with_stub_wt("broken").moira(&["version", "--json"]);

    assert_eq!(
        run.json(),
        json!({"error": {
            "kind": "wt_failed",
            "message": "`wt --version` failed: wt: broken install",
        }})
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn output_that_cannot_be_written_exits_1() {
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = Sandbox::with_stub_wt("0.84.0")
        .command(env!("CARGO_BIN_EXE_moira"))
        .arg("version")
        .stdout(full)
        .output()
        .unwrap();

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("error: can't write to stdout: "),
        "{stderr}"
    );
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn wrong_usage_exits_2() {
    let sandbox = Sandbox::new();
    for (args, message) in [
        (&["frobnicate"][..], "unrecognized subcommand 'frobnicate'"),
        (
            &["version", "--frobnicate"],
            "unexpected argument '--frobnicate' found",
        ),
    ] {
        let run = sandbox.moira(args);
        assert_eq!(run.stdout, "");
        assert!(
            run.stderr.starts_with(&format!("error: {message}\n")),
            "{run:?}"
        );
        assert_eq!(run.code, Some(2));

        let run = sandbox.moira(&[args, &["--json"]].concat());
        assert_eq!(
            run.json(),
            json!({"error": {"kind": "usage", "message": message}})
        );
        assert_eq!(run.stderr, "");
        assert_eq!(run.code, Some(2));
    }
}

#[test]
fn the_dashboard_without_a_terminal_exits_2() {
    let sandbox = Sandbox::new();
    for command in [&[][..], &["dashboard"]] {
        let run = sandbox.moira(command);
        assert_eq!(run.stdout, "");
        assert!(run.stderr.contains("needs a terminal"), "{run:?}");
        assert_eq!(run.code, Some(2));

        let run = sandbox.moira(&[command, &["--json"]].concat());
        assert_eq!(run.json()["error"]["kind"], "usage");
        assert_eq!(run.code, Some(2));
    }
}

#[test]
fn another_protocol_exits_6_before_anything_else() {
    let sandbox = Sandbox::without_wt();
    let message = "the caller speaks protocol 2, but this moira speaks protocol 1";
    // A newer plugin can also use commands and flags this moira doesn't know.
    for args in [
        &["--protocol", "2", "--json", "version"][..],
        &["--protocol=2", "--json", "frobnicate", "--new"],
    ] {
        let run = sandbox.moira(args);
        assert_eq!(
            run.json(),
            json!({"error": {"kind": "protocol_mismatch", "message": message, "protocol": 1}})
        );
        assert_eq!(run.stderr, "");
        assert_eq!(run.code, Some(6));
    }

    let run = sandbox.moira(&["--protocol", "2", "version"]);
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, format!("error: {message}\n"));
    assert_eq!(run.code, Some(6));
}

#[test]
fn the_same_protocol_changes_nothing() {
    let sandbox = Sandbox::with_stub_wt("0.84.0");
    let run = sandbox.moira(&["--protocol", "1", "--json", "version"]);
    assert_eq!(run.json()["protocol"], 1);
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira(&["--protocol", "one", "--json", "version"]);
    assert_eq!(run.json()["error"]["kind"], "usage");
    assert_eq!(run.code, Some(2));

    // After `--` it is an argument like any other.
    let run = sandbox.moira(&["--json", "open", "--", "--protocol", "2"]);
    assert_eq!(run.code, Some(2));
}

/// The golden file of commands, flags and exit codes. Update it on purpose, by
/// running the test with `INSTA_UPDATE=always` and reviewing the diff.
#[test]
fn the_commands_flags_and_exit_codes_match_the_golden_file() {
    let mut golden = String::new();
    describe(&Sandbox::new(), &[], &mut golden);
    insta::assert_snapshot!("commands", golden);
}

/// The JSON shapes of `moira open` with their exit codes. Update it as the
/// golden file above.
#[test]
fn the_json_of_open_matches_its_snapshot() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    let mut snapshot = String::new();

    let mut add = |args| add_json(&sandbox, args, &mut snapshot);
    add(&["open", "feature", "--no-tab"]);
    add(&["open", "feature", "--base", "main", "--no-tab"]);
    sandbox.project_hooks("home/moira", "pre-start = { setup = 'npm install' }");
    add(&["open", "other", "--no-tab"]);

    insta::assert_snapshot!("open", snapshot);
}

/// The same for the commands that ask Rex.
#[test]
fn the_json_of_tabs_and_sessions_matches_its_snapshot() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.rex_service("active");
    let session = Some("session:a");
    sandbox.rex_finds(&[("session:a", session)]);
    sandbox.rex_finds(&[("window:1", session)]);
    sandbox.rex_finds(&[("window:1", session), ("session:a", session)]);
    let mut snapshot = String::new();

    let mut add = |args| add_json(&sandbox, args, &mut snapshot);
    add(&["session", "record", "session:a"]);
    add(&["session", "use", "session:a"]);
    add(&["tab", "record", "feature", "--window", "window:1"]);
    add(&["open", "feature"]);
    sandbox.rex_service("inactive");
    add(&["open", "feature"]);

    insta::assert_snapshot!("rex", snapshot);
}

/// The same for Issue Links.
#[test]
fn the_json_of_links_matches_its_snapshot() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    for branch in ["feature", "eng-12-login", "other"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.bind_to_linear("home/moira");
    let mut snapshot = String::new();

    let mut add = |args| add_json(&sandbox, args, &mut snapshot);
    add(&["link", "ENG-12", "--branch", "feature"]);
    add(&["list"]);
    add(&["unlink", "--branch", "feature"]);
    add(&["link", "feature", "--branch", "feature"]);

    insta::assert_snapshot!("links", snapshot);
}

/// The same for the Issues found for Worktrees without a link.
#[test]
fn the_json_of_guesses_matches_its_snapshot() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = guess::sandbox(&linear, &github, &["eng-1", "eng-404", "login", "plain"]);
    guess::prs(&github, &[("", ""), ("ENG-2 and ENG-3", ""), ("ENG-2", "")]);
    let mut snapshot = String::new();

    add_json(&sandbox, &["link", "--guess"], &mut snapshot);
    let operation = Github::operation("PullRequests");
    let rejected = Github::fixture("unauthorized").to_string();
    github.server.reply(&operation, 401, &rejected);
    add_json(&sandbox, &["link", "--guess"], &mut snapshot);

    insta::assert_snapshot!("guesses", snapshot);
}

/// The same for the Issues of a Tracker.
#[test]
fn the_json_of_refresh_matches_its_snapshot() {
    let orbit = Orbit::start();
    orbit.fails(&Orbit::issue("MOIRA-404"), 404, "not_found");
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    for branch in ["moira-6-model", "moira-404"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    sandbox.moira_in("home/moira", &["list"]);
    let mut snapshot = String::new();

    let mut add = |args| add_json(&sandbox, args, &mut snapshot);
    add(&["refresh"]);
    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    add(&["refresh"]);
    add(&["list"]);

    insta::assert_snapshot!("refresh", snapshot);
}

/// The same for the PRs of a Forge, before and after a lookup that failed.
#[test]
fn the_json_of_prs_matches_its_snapshot() {
    let github = Github::start();
    let sandbox = forge::sandbox(&github);
    let mut snapshot = String::new();

    let mut add = |args| {
        add_json(&sandbox, args, &mut snapshot);
    };
    add(&["refresh"]);
    let operation = Github::operation("PullRequests");
    let rejected = Github::fixture("unauthorized").to_string();
    github.server.reply(&operation, 401, &rejected);
    add(&["refresh"]);
    add(&["list"]);

    insta::assert_snapshot!("prs", snapshot);
}

/// The same for a Start, also of an Issue that gets a Worktree.
#[test]
fn the_json_of_start_matches_its_snapshot() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    orbit.has_issue_9_in("Todo", &[]);
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    sandbox.moira_in("home/moira", &["list"]);
    let mut snapshot = String::new();

    let mut add = |args| add_json(&sandbox, args, &mut snapshot);
    add(&["start", "MOIRA-9"]);
    add(&["start", "MOIRA-3"]);
    add(&["open", "MOIRA-9", "--no-tab"]);
    orbit.fails(&Orbit::change("MOIRA-9"), 409, "conflict");
    add(&["start", "MOIRA-9"]);

    insta::assert_snapshot!("start", snapshot);
}

/// Runs moira with these arguments and `--json`, and adds what it said.
fn add_json(sandbox: &Sandbox, args: &[&str], snapshot: &mut String) {
    let args = [args, &["--json"]].concat();
    let run = sandbox.moira_in("home/moira", &args);
    let mut json = run.json();
    let sources = json.get_mut("sources").and_then(Value::as_array_mut);
    for source in sources.into_iter().flatten() {
        if source["age"].is_u64() {
            source["age"] = Value::from("[seconds]");
        }
    }
    let json = serde_json::to_string_pretty(&json).unwrap();
    let json = json.replace(sandbox.root().to_str().unwrap(), "[sandbox]");
    let code = run.code.unwrap();
    let args = args.join(" ");
    writeln!(snapshot, "$ moira {args}\n{json}\nexit {code}\n").unwrap();
}

/// Adds the help of the command at `path` and of every command below it.
fn describe(sandbox: &Sandbox, path: &[&str], golden: &mut String) {
    let run = sandbox.moira(&[path, &["--help"]].concat());
    assert_eq!(run.code, Some(0), "{run:?}");
    writeln!(golden, "$ {}\n", [&["moira"], path].concat().join(" ")).unwrap();
    writeln!(golden, "{}", run.stdout).unwrap();

    let commands = run
        .stdout
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        // Longer descriptions wrap onto lines with a deeper indent.
        .filter(|line| !line.starts_with("   "))
        .filter_map(|line| line.split_whitespace().next());
    for command in commands {
        describe(sandbox, &[path, &[command]].concat(), golden);
    }
}

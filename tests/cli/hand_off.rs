//! How `moira open`, typed in Rex, has the plugin open the Tab.

use serde_json::json;

use crate::sandbox::{Run, Sandbox};

fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.rex_service("active");
    sandbox
}

/// Runs moira in the Project, in a Rex terminal.
fn in_rex(sandbox: &Sandbox, args: &[&str]) -> Run {
    let output = sandbox
        .command(env!("CARGO_BIN_EXE_moira"))
        .current_dir(sandbox.dir("home/moira"))
        .env("REX_BLOCK", "block:1")
        .args(args)
        .output();
    Run::from(output.expect("run moira"))
}

/// The call that hands this branch off.
fn hand_off(sandbox: &Sandbox, branch: &str) -> String {
    // The hooks already ran, so the plugin has to skip them.
    let args = json!({
        "as_branch": true,
        "no_hooks": true,
        "project": sandbox.path("home/moira"),
        "target": branch,
    });
    format!("rex --autostart=false do moira_open --json --args {args}")
}

#[test]
fn in_rex_the_plugin_opens_the_tab() {
    let sandbox = sandbox();
    let call = hand_off(&sandbox, "feature");
    sandbox.reply(&call, r#"echo '{"window_id":"window:1"}'"#);

    let run = in_rex(&sandbox, &["open", "feature"]);

    assert!(run.stdout.starts_with("Created Worktree feature at "));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(sandbox.rex_calls(), [call]);
}

#[test]
fn what_the_plugin_could_not_do_is_a_warning() {
    let sandbox = sandbox();
    sandbox.reply(
        &hand_off(&sandbox, "feature"),
        r#"echo '{"window_id":"window:1","warnings":["no Rex app is connected"]}'"#,
    );

    let run = in_rex(&sandbox, &["open", "feature"]);

    assert_eq!(run.stderr, "warning: no Rex app is connected\n");
    assert_eq!(run.code, Some(0));
}

#[test]
fn cancelling_in_the_palette_is_not_an_error() {
    let sandbox = sandbox();
    sandbox.reply(&hand_off(&sandbox, "feature"), "echo null");

    let run = in_rex(&sandbox, &["open", "feature"]);

    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(sandbox.rex_calls().len(), 1);
}

#[test]
fn without_the_plugin_the_worktree_is_still_made() {
    let sandbox = sandbox();
    sandbox.reply(
        &hand_off(&sandbox, "feature"),
        "echo 'Error: no action named \"moira_open\".' >&2; exit 1",
    );

    let run = in_rex(&sandbox, &["open", "feature"]);

    assert!(run.stdout.starts_with("Created Worktree feature at "));
    assert_eq!(
        run.stderr,
        "error: can't open a Tab: `rex` failed: Error: no action named \"moira_open\".\n"
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn without_a_running_rex_the_worktree_is_still_made() {
    let sandbox = sandbox();
    sandbox.rex_service("inactive");

    let run = in_rex(&sandbox, &["open", "feature"]);

    assert!(run.stdout.starts_with("Created Worktree feature at "));
    assert_eq!(run.stderr, "error: can't open a Tab: Rex isn't running\n");
    assert_eq!(run.code, Some(1));
    assert!(sandbox.rex_calls().is_empty());
}

#[test]
fn json_and_no_tab_never_hand_off_and_neither_does_a_terminal_outside_rex() {
    let sandbox = sandbox();

    let run = in_rex(&sandbox, &["open", "feature", "--no-tab"]);
    assert_eq!(run.code, Some(0));
    let run = sandbox.moira_in("home/moira", &["open", "feature"]);
    assert_eq!(run.code, Some(0));
    assert!(sandbox.calls().is_empty());

    // This asks Rex whether it runs, but not for a Tab.
    sandbox.reply("rex --autostart=false api call server.status", "echo '{}'");
    let run = in_rex(&sandbox, &["open", "feature", "--json"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(
        sandbox.rex_calls(),
        ["rex --autostart=false api call server.status"]
    );
}

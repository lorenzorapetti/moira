//! How moira talks to Rex without ever starting it, whatever the command.

use std::os::unix::fs::MetadataExt;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::sandbox::{LIST_SOCKETS, Run, Sandbox, lookup};

const RECORD: [&str; 6] = ["tab", "record", "feature", "--window", "window:1", "--json"];

fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox
}

/// Runs a command that has to ask Rex about `window:1`.
fn record(sandbox: &Sandbox) -> Run {
    record_with(sandbox, |_| {})
}

/// The same in another environment.
fn record_with(sandbox: &Sandbox, change: impl FnOnce(&mut Command)) -> Run {
    let mut command = sandbox.command(env!("CARGO_BIN_EXE_moira"));
    command.current_dir(sandbox.dir("home/moira")).args(RECORD);
    change(&mut command);
    Run::from(command.output().expect("run moira"))
}

fn unavailable(message: &str) -> Value {
    json!({"error": {"kind": "rex_unavailable", "message": message}})
}

/// Checks that moira reported this, exited 1 and recorded nothing.
fn assert_unavailable(sandbox: &Sandbox, run: &Run, message: &str) {
    assert_eq!(run.json(), unavailable(message));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(1));
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_stopped_or_failed_service_means_rex_is_not_running_and_is_not_called() {
    for state in ["inactive", "failed"] {
        let sandbox = sandbox();
        sandbox.rex_service(state);

        let run = record(&sandbox);

        assert_unavailable(&sandbox, &run, "Rex isn't running");
        assert!(sandbox.rex_calls().is_empty(), "{state}");
    }
}

#[test]
fn a_running_or_starting_service_is_asked_without_autostart() {
    for state in ["active", "reloading", "activating"] {
        let sandbox = sandbox();
        sandbox.rex_service(state);
        sandbox.rex_finds(&[("window:1", Some("session:a"))]);

        let run = record(&sandbox);

        assert_eq!(run.code, Some(0), "{state}: {run:?}");
        assert_eq!(sandbox.rex_calls(), [lookup(&["window:1"])]);
    }
}

#[test]
fn a_stopping_service_is_not_called_because_its_programs_can_still_run() {
    let sandbox = sandbox();
    sandbox.rex_service("deactivating");

    let run = record(&sandbox);

    assert_unavailable(
        &sandbox,
        &run,
        "can't reach Rex: my-rex.service is deactivating",
    );
    assert!(sandbox.rex_calls().is_empty());
}

#[test]
fn a_systemctl_that_hangs_for_2_seconds_leaves_moira_unable_to_tell() {
    let sandbox = sandbox();
    sandbox.reply(LIST_SOCKETS, "exec sleep 10");

    let start = Instant::now();
    let run = record(&sandbox);
    let took = start.elapsed();

    assert_unavailable(&sandbox, &run, "can't reach Rex: `systemctl` took over 2 s");
    assert!(sandbox.rex_calls().is_empty());
    assert!(took >= Duration::from_secs(2), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn a_service_whose_state_cannot_be_read_is_not_called() {
    let sandbox = sandbox();
    sandbox.rex_service("active");
    sandbox.reply(
        "systemctl --user show my-rex.service --property=ActiveState --value",
        "echo 'Connection reset' >&2; exit 1",
    );

    let run = record(&sandbox);

    let message = "can't reach Rex: `systemctl` failed: Connection reset";
    assert_unavailable(&sandbox, &run, message);
    assert!(sandbox.rex_calls().is_empty());
}

#[test]
fn sockets_that_cannot_be_listed_leave_moira_unable_to_tell() {
    for (script, message) in [
        ("echo 'Access denied' >&2; exit 1", "Access denied"),
        ("exit 1", "exit status: 1"),
    ] {
        let sandbox = sandbox();
        sandbox.reply(LIST_SOCKETS, script);

        let run = record(&sandbox);

        let message = format!("can't reach Rex: `systemctl` failed: {message}");
        assert_unavailable(&sandbox, &run, &message);
        assert!(sandbox.rex_calls().is_empty());
    }
}

#[test]
fn both_calls_of_systemctl_share_the_2_seconds() {
    let sandbox = sandbox();
    sandbox.reply(
        LIST_SOCKETS,
        &format!(
            r#"sleep 1; echo '[{{"listen":"{}","activates":"my-rex.service"}}]'"#,
            sandbox.path("runtime/rex/server.sock")
        ),
    );
    sandbox.reply(
        "systemctl --user show my-rex.service --property=ActiveState --value",
        "exec sleep 10",
    );

    let start = Instant::now();
    let run = record(&sandbox);
    let took = start.elapsed();

    assert_unavailable(&sandbox, &run, "can't reach Rex: `systemctl` took over 2 s");
    assert!(took < Duration::from_millis(2800), "{took:?}");
}

#[test]
fn without_systemd_rex_is_asked_right_away() {
    // No systemctl, no user systemd to talk to, or no socket of Rex's in it.
    for systemctl in [
        None,
        Some("echo 'Failed to connect to user scope bus via local transport: …' >&2; exit 1"),
        Some("echo 'System has not been booted with systemd as init system' >&2; exit 1"),
        Some("echo '[]'"),
    ] {
        let mut sandbox = sandbox();
        match systemctl {
            None => sandbox.remove_systemctl(),
            Some(script) => sandbox.reply(LIST_SOCKETS, script),
        }
        sandbox.rex_finds(&[("window:1", Some("session:a"))]);

        let run = record(&sandbox);

        assert_eq!(run.code, Some(0), "{systemctl:?}: {run:?}");
        assert_eq!(sandbox.rex_calls(), [lookup(&["window:1"])]);
    }
}

#[test]
fn exit_4_means_not_running_and_other_failures_leave_moira_unable_to_tell() {
    for (script, message) in [
        ("exit 4", "Rex isn't running"),
        (
            "echo 'Error: boom' >&2; exit 1",
            "can't reach Rex: `rex` failed: Error: boom",
        ),
        (
            "echo '{\"results\":[]}'",
            "can't reach Rex: can't read its answer: it has the wrong number of results",
        ),
        (
            r#"echo '{"results":[{"query":"window:1","status":"ambiguous"}]}'"#,
            "can't reach Rex: can't read its answer: an ID is ambiguous",
        ),
    ] {
        let sandbox = sandbox();
        sandbox.rex_service("active");
        sandbox.reply(&lookup(&["window:1"]), script);

        let run = record(&sandbox);

        assert_unavailable(&sandbox, &run, message);
    }
}

#[test]
fn a_local_rex_server_is_the_socket_to_look_for() {
    for prefix in ["", "unix://"] {
        let sandbox = sandbox();
        let socket = sandbox.path("runtime/private.sock");
        sandbox.rex_service_at(&socket, "inactive");

        let server = format!("{prefix}{socket}");
        let run = record_with(&sandbox, |command| {
            command.env("REX_SERVER", server);
        });

        assert_unavailable(&sandbox, &run, "Rex isn't running");
        assert!(sandbox.rex_calls().is_empty());
    }
}

#[test]
fn without_a_runtime_folder_in_the_environment_the_default_one_counts() {
    let sandbox = sandbox();
    let user = std::fs::metadata(sandbox.root()).unwrap().uid();
    let folder = format!("/run/user/{user}");
    sandbox.rex_service_at(&format!("{folder}/rex/server.sock"), "inactive");

    let run = record_with(&sandbox, |command| {
        command.env_remove("XDG_RUNTIME_DIR");
    });

    assert_unavailable(&sandbox, &run, "Rex isn't running");
    assert!(sandbox.rex_calls().is_empty());
}

#[test]
fn a_rex_server_on_another_machine_is_unsupported() {
    // Rex takes a relative path for a host too.
    for server in ["studio", "https://studio:7297", "rex.sock"] {
        let sandbox = sandbox();

        let run = record_with(&sandbox, |command| {
            command.env("REX_SERVER", server);
        });

        let message = format!(
            "can't reach Rex: REX_SERVER is {server}, and moira only works with a local Rex"
        );
        assert_unavailable(&sandbox, &run, &message);
        assert!(sandbox.calls().is_empty());
    }
}

#[test]
fn every_call_checks_again() {
    let sandbox = sandbox();
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    assert_eq!(record(&sandbox).code, Some(0));

    sandbox.rex_service("inactive");
    let run = sandbox.moira_in(
        "home/moira",
        &["tab", "record", "feature", "--window", "window:2", "--json"],
    );

    assert_eq!(run.json(), unavailable("Rex isn't running"));
    assert_eq!(sandbox.rex_calls().len(), 1);
}

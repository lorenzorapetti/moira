//! `moira daemon`: one copy, for as long as Rex runs.

use std::fs;
use std::process::{Child, Stdio};
use std::thread;
use std::time::Duration;

use serde_json::json;

use crate::sandbox::{EVENTS, LIST_SOCKETS, Run, Sandbox, wait_until};

/// A daemon in the background, killed at the end of the test.
struct Daemon(Option<Child>);

impl Daemon {
    /// Starts it and waits until it listens to Rex.
    fn start(sandbox: &Sandbox) -> Self {
        let listening = |sandbox: &Sandbox| {
            let calls = sandbox.rex_calls();
            calls.iter().filter(|call| *call == EVENTS).count()
        };
        let before = listening(sandbox);
        let child = sandbox
            .command(env!("CARGO_BIN_EXE_moira"))
            .arg("daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run moira");
        let mut daemon = Self(Some(child));
        wait_until("the daemon listens", || {
            assert!(daemon.is_running(), "{:?}", daemon.end());
            listening(sandbox) > before
        });
        daemon
    }

    fn is_running(&mut self) -> bool {
        let child = self.0.as_mut().unwrap();
        child.try_wait().unwrap().is_none()
    }

    /// Waits until it ends by itself.
    fn end(&mut self) -> Run {
        wait_until("the daemon ends", || !self.is_running());
        Run::from(self.0.take().unwrap().wait_with_output().unwrap())
    }

    fn kill(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.0.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn it_ends_with_an_error_when_the_event_stream_ends_and_does_not_reconnect() {
    let sandbox = Sandbox::new();
    let events = sandbox.rex_events();
    let mut daemon = Daemon::start(&sandbox);

    drop(events);
    let run = daemon.end();

    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        "error: can't reach Rex: its event stream ended\n"
    );
    assert_eq!(run.code, Some(1));
    assert_eq!(sandbox.rex_calls(), [EVENTS]);
}

#[test]
fn it_skips_unknown_events_and_other_lines() {
    let sandbox = Sandbox::new();
    let mut events = sandbox.rex_events();
    let mut daemon = Daemon::start(&sandbox);

    events.send(b"{\"type\":\"brand_new\",\"more\":[1]}\n");
    events.send(b"\nnot JSON\n[]\nnull\n\xff\xfe\n{\"type\":\n");
    // Time for the daemon to read them.
    thread::sleep(Duration::from_millis(300));
    assert!(daemon.is_running());
    // The last line can be cut off.
    events.send(b"{\"type\":\"session_ev");
    drop(events);
    let run = daemon.end();

    assert_eq!(
        run.stderr,
        "error: can't reach Rex: its event stream ended\n"
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_second_daemon_says_so_and_exits_0() {
    let sandbox = Sandbox::new();
    let _events = sandbox.rex_events();
    let mut daemon = Daemon::start(&sandbox);
    assert!(sandbox.dir("runtime/moira/daemon.lock").is_file());

    let run = sandbox.moira(&["daemon"]);
    assert_eq!(run.stdout, "already running\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira(&["daemon", "--json"]);
    assert_eq!(run.json(), json!({"already_running": true}));
    assert_eq!(run.code, Some(0));

    assert_eq!(sandbox.rex_calls(), [EVENTS]);
    assert!(daemon.is_running());
}

#[test]
fn a_lock_it_cannot_use_is_an_error_with_its_path() {
    let sandbox = Sandbox::new();
    fs::write(sandbox.dir("runtime/moira"), "in the way").unwrap();

    let run = sandbox.moira(&["daemon", "--json"]);

    let error = &run.json()["error"];
    assert_eq!(error["kind"], "lock_failed");
    let message = error["message"].as_str().unwrap();
    let path = sandbox.path("runtime/moira/daemon.lock");
    assert!(
        message.starts_with(&format!("can't lock {path}: ")),
        "{message}"
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn another_daemon_can_start_after_the_first_one_ended_or_was_killed() {
    let sandbox = Sandbox::new();
    let events = sandbox.rex_events();
    let mut ended = Daemon::start(&sandbox);
    drop(events);
    ended.end();

    let _events = sandbox.rex_events();
    Daemon::start(&sandbox).kill();

    Daemon::start(&sandbox);
}

#[test]
fn with_rex_stopped_it_exits_1_and_does_not_call_rex() {
    let sandbox = Sandbox::new();
    sandbox.rex_service("inactive");

    let run = sandbox.moira(&["daemon"]);
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, "error: Rex isn't running\n");
    assert_eq!(run.code, Some(1));

    let run = sandbox.moira(&["daemon", "--json"]);
    assert_eq!(
        run.json(),
        json!({"error": {"kind": "rex_unavailable", "message": "Rex isn't running"}})
    );
    assert_eq!(run.code, Some(1));
    assert!(sandbox.rex_calls().is_empty());
}

#[test]
fn without_systemd_it_learns_from_rex_that_it_is_not_running() {
    let sandbox = Sandbox::new();
    sandbox.reply(LIST_SOCKETS, "echo '[]'");
    sandbox.reply(EVENTS, "exit 4");

    let run = sandbox.moira(&["daemon"]);

    assert_eq!(run.stderr, "error: Rex isn't running\n");
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_failing_rex_is_an_error_with_its_own_message_in_the_log() {
    let sandbox = Sandbox::new();
    sandbox.rex_service("active");
    sandbox.reply(EVENTS, "echo 'Error: boom' >&2; exit 1");

    let run = sandbox.moira(&["daemon"]);

    assert_eq!(
        run.stderr,
        "Error: boom\nerror: can't reach Rex: `rex` failed: exit status: 1\n"
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_state_from_a_newer_moira_exits_7() {
    let sandbox = Sandbox::new();
    sandbox.rex_service("active");
    fs::create_dir(sandbox.dir("state/moira")).unwrap();
    let state = r#"{"version": 2, "projects": []}"#;
    fs::write(sandbox.dir("state/moira/state.json"), state).unwrap();

    let run = sandbox.moira(&["daemon"]);
    assert!(run.stderr.contains("from a newer moira"), "{run:?}");
    assert_eq!(run.code, Some(7));

    let run = sandbox.moira(&["daemon", "--json"]);
    assert_eq!(run.json()["error"]["kind"], "state_too_new");
    assert_eq!(run.code, Some(7));

    // Only the daemon has a code of its own for it.
    assert_eq!(sandbox.moira(&["list"]).code, Some(1));

    // The newer moira can have a newer config too.
    sandbox.config("new_option = true");
    assert_eq!(
        sandbox.moira(&["list", "--json"]).json()["error"]["kind"],
        "config"
    );
    assert_eq!(sandbox.moira(&["daemon"]).code, Some(7));
    assert!(sandbox.rex_calls().is_empty());
}

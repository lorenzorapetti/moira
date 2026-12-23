//! `moira daemon`: one copy, for as long as Rex runs, that records new Tabs and
//! remembers which were used last.

use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};

use crate::sandbox::{
    EVENTS, EventStream, LIST_APPS, LIST_SOCKETS, Run, STATUS, Sandbox, lookup, read_windows,
    wait_until,
};

/// A daemon in the background, killed at the end of the test.
pub struct Daemon(Option<Child>);

impl Daemon {
    /// Starts it and waits until it listens to Rex and checks the open tabs.
    pub fn start(sandbox: &Sandbox) -> Self {
        Self::start_as(sandbox, sandbox.command(env!("CARGO_BIN_EXE_moira")))
    }

    /// Starts it with a command that ends in `moira`.
    fn start_as(sandbox: &Sandbox, mut command: Command) -> Self {
        let check = read_windows(&json!({}));
        let listening = |sandbox: &Sandbox| {
            let calls = sandbox.rex_calls();
            calls.iter().filter(|call| **call == check).count()
        };
        let before = listening(sandbox);
        let child = command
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

    pub fn is_running(&mut self) -> bool {
        let child = self.0.as_mut().unwrap();
        child.try_wait().unwrap().is_none()
    }

    /// Waits until it ends by itself.
    pub fn end(&mut self) -> Run {
        wait_until("the daemon ends", || !self.is_running());
        Run::from(self.0.take().unwrap().wait_with_output().unwrap())
    }

    /// Asks it to end, as systemd, Ctrl-C or a terminal that closes do.
    pub fn signal(&self, signal: Signal) {
        let child = self.0.as_ref().unwrap();
        kill_process(Pid::from_child(child), signal).unwrap();
    }

    pub fn kill(mut self) {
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

/// What a daemon calls when nothing is created.
fn listening() -> [String; 4] {
    [
        EVENTS.into(),
        STATUS.into(),
        LIST_APPS.into(),
        read_windows(&json!({})),
    ]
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
    assert_eq!(sandbox.rex_calls(), listening());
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

    assert_eq!(sandbox.rex_calls(), listening());
    assert!(daemon.is_running());
}

/// The dashboard looks at the lock like this, though only for a moment.
#[test]
fn it_starts_while_another_process_looks_whether_a_daemon_runs() {
    let sandbox = Sandbox::new();
    let _events = sandbox.rex_events();
    fs::create_dir(sandbox.dir("runtime/moira")).unwrap();
    let lock = File::create(sandbox.dir("runtime/moira/daemon.lock")).unwrap();
    lock.lock_shared().unwrap();
    let looking = thread::spawn(move || {
        // Long enough that the daemon surely tries to take it meanwhile.
        thread::sleep(Duration::from_secs(1));
        lock.unlock().unwrap();
    });

    let mut daemon = Daemon::start(&sandbox);
    looking.join().unwrap();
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
    sandbox.reply(STATUS, "exit 4");

    let run = sandbox.moira(&["daemon"]);

    assert_eq!(run.stderr, "error: Rex isn't running\n");
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_failing_rex_is_an_error_with_its_own_message_in_the_log() {
    let sandbox = Sandbox::new();
    sandbox.rex_service("active");
    sandbox.reply(EVENTS, "echo 'Error: boom' >&2; exit 1");
    sandbox.reply(STATUS, "exit 1");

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

/// A running Rex, and the Project `home/moira` with the Worktree `feature` in
/// `home/moira.feature`.
fn sandbox() -> (Sandbox, EventStream) {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira", &["list"]);
    let events = sandbox.rex_events();
    (sandbox, events)
}

/// Rex creates a tab with panes in these folders.
fn create(
    sandbox: &Sandbox,
    events: &mut EventStream,
    window: &str,
    session: &str,
    folders: &[&str],
) {
    let only = json!({"session_id": session, "window_id": window});
    sandbox.rex_windows(&only, &[(window, session, folders)]);
    send_created(events, window, session);
}

/// Rex says that it created a tab.
fn send_created(events: &mut EventStream, window: &str, session: &str) {
    events.send(created(window, session).as_bytes());
}

fn created(window: &str, session: &str) -> String {
    let payload = json!({"window_id": window, "label": "Tab"});
    session_event(session, "window_created", &payload)
}

/// The line for something that happened in a session.
pub fn session_event(session: &str, kind: &str, payload: &Value) -> String {
    let event = json!({"type": "session_event", "payload": {
        "session_id": session,
        "event": {"type": kind, "payload": payload},
    }});
    format!("{event}\n")
}

/// A state that has only this record, of the Project `home/moira`.
fn state_with(sandbox: &Sandbox, record: &Value) -> String {
    let path = sandbox.path("home/moira");
    json!({"version": 1, "projects": { path: record }}).to_string()
}

/// Replaces the state with one that has only this record of `home/moira`.
fn write_record(sandbox: &Sandbox, record: &Value) {
    let state = state_with(sandbox, record);
    fs::write(sandbox.dir("state/moira/state.json"), state).unwrap();
}

/// The Tabs of the Worktree `feature`.
fn tabs(sandbox: &Sandbox) -> Value {
    sandbox.state_of("home/moira")["worktrees"]["feature"]["tabs"].clone()
}

/// Creates one more tab in the Worktree and waits until it is recorded, so that the
/// daemon is done with everything before it. `recorded` are its other living Tabs.
fn create_last(sandbox: &Sandbox, events: &mut EventStream, recorded: &[&str]) {
    let mut found = vec![("window:last", Some("session:a"))];
    found.extend(recorded.iter().map(|tab| (*tab, Some("session:a"))));
    sandbox.rex_finds(&found);
    let folders = ["home/moira.feature"];
    create(sandbox, events, "window:last", "session:a", &folders);
    let tabs_then: Vec<&str> = recorded.iter().copied().chain(["window:last"]).collect();
    wait_until("the last tab is recorded", || {
        tabs(sandbox) == json!(tabs_then)
    });
}

#[test]
fn a_tab_created_in_a_worktree_becomes_its_tab() {
    let (sandbox, mut events) = sandbox();
    fs::create_dir(sandbox.dir("home/moira.feature/src")).unwrap();
    let mut daemon = Daemon::start(&sandbox);

    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    // One of its panes is enough, also in a subfolder.
    let folders = ["home", "home/moira.feature/src"];
    create(&sandbox, &mut events, "window:1", "session:a", &folders);
    wait_until("the Tab is recorded", || {
        tabs(&sandbox) == json!(["window:1"])
    });

    let run = sandbox.moira_in("home/moira", &["open", "feature", "--json"]);
    assert_eq!(
        run.json()["tab"],
        json!({"window_id": "window:1", "session_id": "session:a"})
    );
    drop(events);
    assert_eq!(
        daemon.end().stderr,
        "error: can't reach Rex: its event stream ended\n"
    );
}

#[test]
fn tabs_open_before_the_daemon_are_recorded_at_startup() {
    let (sandbox, _events) = sandbox();
    sandbox.rex_windows(
        &json!({}),
        &[
            ("window:1", "session:a", &["home/moira.feature"]),
            ("window:2", "session:b", &["home"]),
            ("window:3", "session:b", &["home/moira.feature"]),
        ],
    );
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    sandbox.rex_finds(&[
        ("window:3", Some("session:b")),
        ("window:1", Some("session:a")),
    ]);

    let _daemon = Daemon::start(&sandbox);

    wait_until("the Tabs are recorded", || {
        tabs(&sandbox) == json!(["window:1", "window:3"])
    });
}

/// Naming a repo in the config makes it a Project, also before a command registers it.
#[test]
fn a_tab_of_a_project_only_the_config_names_is_recorded() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    let mut events = sandbox.rex_events();
    let _daemon = Daemon::start(&sandbox);
    // The daemon was there before it, and reads it for each new tab.
    let path = sandbox.path("home/moira");
    sandbox.config(&format!("[project.{path:?}]\n"));

    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let folders = ["home/moira.feature"];
    create(&sandbox, &mut events, "window:1", "session:a", &folders);

    wait_until("the state is written", || {
        sandbox.dir("state/moira/state.json").exists()
    });
    assert_eq!(tabs(&sandbox), json!(["window:1"]));
}

#[test]
fn a_broken_config_does_not_keep_it_from_recording_tabs() {
    let (sandbox, mut events) = sandbox();
    let _daemon = Daemon::start(&sandbox);
    sandbox.config("broken");

    create_last(&sandbox, &mut events, &[]);
}

#[test]
fn the_first_tab_of_a_new_session_is_recorded() {
    let (sandbox, mut events) = sandbox();
    let _daemon = Daemon::start(&sandbox);

    // Rex sends no `window_created` for it.
    let folders: &[&str] = &["home/moira.feature"];
    let only = json!({"session_id": "session:new"});
    sandbox.rex_windows(&only, &[("window:1", "session:new", folders)]);
    sandbox.rex_finds(&[("window:1", Some("session:new"))]);
    let session = json!({"session_id": "session:new", "label": "New"});
    let event = json!({"type": "session_created", "payload": {"session": session}});
    events.send(format!("{event}\n").as_bytes());

    wait_until("the Tab is recorded", || {
        tabs(&sandbox) == json!(["window:1"])
    });
}

#[test]
fn tabs_that_are_in_no_worktree_of_a_known_project_are_not_recorded() {
    let (sandbox, mut events) = sandbox();
    sandbox.repo("home/unknown");
    sandbox.worktree("home/unknown", "other");
    let detach = ["worktree", "add", "--quiet", "--detach", "../detached"];
    sandbox.run_in("home/moira", "git", &detach);
    let mut daemon = Daemon::start(&sandbox);

    let folders = [
        "home",
        "home/moira",
        "home/moira/.git",
        "home/detached",
        "home/unknown.other",
        "home/deleted",
    ];
    for (number, folder) in folders.into_iter().enumerate() {
        let window = format!("window:{number}");
        create(&sandbox, &mut events, &window, "session:a", &[folder]);
    }
    // A pane can have no folder at all.
    create(&sandbox, &mut events, "window:none", "session:a", &[]);
    create_last(&sandbox, &mut events, &[]);

    let state = fs::read(sandbox.dir("state/moira/state.json")).unwrap();
    let state: Value = serde_json::from_slice(&state).unwrap();
    let project = json!({"worktrees": {"feature": {"tabs": ["window:last"]}}});
    assert_eq!(
        state["projects"],
        json!({ sandbox.path("home/moira"): project })
    );
    drop(events);
    assert_eq!(
        daemon.end().stderr,
        "error: can't reach Rex: its event stream ended\n"
    );
}

#[test]
fn a_tab_that_went_to_a_worktree_later_is_not_recorded() {
    let (sandbox, mut events) = sandbox();
    let _daemon = Daemon::start(&sandbox);

    create(&sandbox, &mut events, "window:1", "session:a", &["home"]);
    wait_until("the tab is checked", || {
        let calls = sandbox.rex_calls();
        calls.iter().any(|call| call.contains("window:1"))
    });
    let changed = json!({"type": "session_event", "payload": {
        "session_id": "session:a",
        "event": {"type": "block_event", "payload": {
            "block_id": "block:1",
            "name": "pwd_changed",
            "payload": {"pwd": sandbox.path("home/moira.feature")},
        }},
    }});
    events.send(format!("{changed}\n").as_bytes());
    // Moving it to another session creates it there again.
    let folders = ["home/moira.feature"];
    create(&sandbox, &mut events, "window:1", "session:b", &folders);

    create_last(&sandbox, &mut events, &[]);
}

#[test]
fn a_reopened_tab_is_recorded_again() {
    let (sandbox, mut events) = sandbox();
    let _daemon = Daemon::start(&sandbox);
    let folders = ["home/moira.feature"];
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    create(&sandbox, &mut events, "window:1", "session:a", &folders);
    wait_until("the Tab is recorded", || {
        tabs(&sandbox) == json!(["window:1"])
    });
    // It is closed, so another one replaces it.
    sandbox.rex_finds(&[("window:2", Some("session:a")), ("window:1", None)]);
    create(&sandbox, &mut events, "window:2", "session:a", &folders);
    wait_until("the closed Tab is dropped", || {
        tabs(&sandbox) == json!(["window:2"])
    });

    sandbox.rex_finds(&[
        ("window:1", Some("session:a")),
        ("window:2", Some("session:a")),
    ]);
    create(&sandbox, &mut events, "window:1", "session:a", &folders);

    wait_until("the Tab is recorded again", || {
        tabs(&sandbox) == json!(["window:2", "window:1"])
    });
}

#[test]
fn a_tab_stays_with_its_worktree_and_the_records_beside_it_stay_too() {
    let (sandbox, mut events) = sandbox();
    sandbox.worktree("home/moira", "other");
    let records = |tabs: &[&str]| {
        json!({
            "session_id": "session:a",
            "worktrees": {"feature": {"issue": "ENG-12", "tabs": tabs}},
        })
    };
    write_record(&sandbox, &records(&["window:1", "window:2"]));
    // Its pane is in another Worktree now.
    let folders: &[&str] = &["home/moira.other"];
    sandbox.rex_windows(&json!({}), &[("window:1", "session:a", folders)]);
    let _daemon = Daemon::start(&sandbox);

    sandbox.rex_finds(&[
        ("window:3", Some("session:b")),
        ("window:1", Some("session:a")),
        ("window:2", None),
    ]);
    let folders = ["home/moira.feature"];
    create(&sandbox, &mut events, "window:3", "session:b", &folders);

    wait_until("the new Tab is recorded", || {
        sandbox.state_of("home/moira") == records(&["window:1", "window:3"])
    });
}

#[test]
fn a_tab_the_plugin_records_meanwhile_stays_with_the_worktree_it_chose() {
    let (sandbox, mut events) = sandbox();
    sandbox.worktree("home/moira", "other");
    let _daemon = Daemon::start(&sandbox);
    let records = json!({"worktrees": {"feature": {"tabs": ["window:1"]}}});
    let recorded = sandbox.dir("recorded.json");
    fs::write(&recorded, state_with(&sandbox, &records)).unwrap();

    // The plugin is done while the daemon asks Rex about the tab.
    let target = json!({"kind": "window", "session_id": "session:a", "label": "Tab"});
    let result = json!({"query": "window:1", "status": "resolved", "target": target});
    let script = format!(
        "cp '{}' '{}'; echo '{}'",
        recorded.display(),
        sandbox.path("state/moira/state.json"),
        json!({"results": [result]})
    );
    sandbox.reply(&lookup(&["window:1"]), &script);
    let folders = ["home/moira.other"];
    create(&sandbox, &mut events, "window:1", "session:a", &folders);

    create_last(&sandbox, &mut events, &["window:1"]);
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"tabs": ["window:1", "window:last"]}}})
    );
}

#[test]
fn a_tab_noticed_while_the_state_is_locked_is_recorded_later() {
    let (sandbox, mut events) = sandbox();
    let mut daemon = Daemon::start(&sandbox);
    let lock = File::open(sandbox.dir("state/moira/state.lock")).unwrap();
    lock.lock().unwrap();

    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let folders = ["home/moira.feature"];
    create(&sandbox, &mut events, "window:1", "session:a", &folders);
    // Longer than one attempt waits.
    thread::sleep(Duration::from_millis(1500));
    assert!(daemon.is_running());
    assert_eq!(tabs(&sandbox), Value::Null);

    lock.unlock().unwrap();
    wait_until("the Tab is recorded", || {
        tabs(&sandbox) == json!(["window:1"])
    });
    drop(events);
    let run = daemon.end();
    let warnings = run.stderr.matches("new Tabs are recorded later").count();
    assert_eq!(warnings, 1, "{run:?}");
}

#[test]
fn a_state_that_becomes_too_new_ends_it_with_7() {
    let (sandbox, _events) = sandbox();
    let mut daemon = Daemon::start(&sandbox);
    let state = r#"{"version": 2, "projects": []}"#;
    fs::write(sandbox.dir("state/moira/state.json"), state).unwrap();

    // Nothing is created, so it has to look by itself.
    let run = daemon.end();

    assert!(run.stderr.contains("from a newer moira"), "{run:?}");
    assert_eq!(run.code, Some(7));
}

#[test]
fn when_rex_cannot_tell_the_tabs_it_ends_so_that_the_next_one_checks_them_all() {
    let (sandbox, mut events) = sandbox();
    let all = read_windows(&json!({}));
    sandbox.reply(&all, "echo 'Error: boom' >&2; exit 1");
    let run = sandbox.moira(&["daemon"]);
    let error = "error: can't reach Rex: `rex` failed: Error: boom\n";
    assert_eq!((run.stderr.as_str(), run.code), (error, Some(1)));

    sandbox.rex_windows(&json!({}), &[]);
    let mut daemon = Daemon::start(&sandbox);
    let only = json!({"session_id": "session:a", "window_id": "window:1"});
    sandbox.reply(&read_windows(&only), "echo 'Error: boom' >&2; exit 1");
    send_created(&mut events, "window:1", "session:a");
    let run = daemon.end();
    assert_eq!((run.stderr.as_str(), run.code), (error, Some(1)));
}

/// Rex says that another tab of this session is the active one now.
fn activate(events: &mut EventStream, window: &str) {
    events.send(activated(window).as_bytes());
}

fn activated(window: &str) -> String {
    let payload = json!({"window_id": window});
    session_event("session:a", "active_window_changed", &payload)
}

/// `sandbox` with the living Tabs `window:1` and `window:2` of `feature`, and
/// `window:3` of `other`.
fn with_tabs() -> (Sandbox, EventStream) {
    let (sandbox, events) = sandbox();
    sandbox.worktree("home/moira", "other");
    let worktrees = json!({
        "feature": {"tabs": ["window:1", "window:2"]},
        "other": {"tabs": ["window:3"]},
    });
    write_record(&sandbox, &json!({"worktrees": worktrees}));
    sandbox.rex_finds(&[
        ("window:1", Some("session:a")),
        ("window:2", Some("session:a")),
    ]);
    (sandbox, events)
}

/// Where the daemon keeps which tabs were used last.
fn used_file(sandbox: &Sandbox) -> PathBuf {
    sandbox.dir("cache/moira/v1/used-windows.json")
}

/// The tabs the daemon saw in use, the last one first.
fn used_windows(sandbox: &Sandbox) -> Value {
    serde_json::from_slice(&fs::read(used_file(sandbox)).unwrap()).unwrap()
}

/// The Tab that `moira open` goes to for the Worktree `feature`.
fn opened_tab(sandbox: &Sandbox) -> Value {
    let run = sandbox.moira_in("home/moira", &["open", "feature", "--json"]);
    assert_eq!((run.stderr.as_str(), run.code), ("", Some(0)));
    run.json()["tab"]["window_id"].clone()
}

#[test]
fn opening_a_worktree_goes_to_the_tab_used_last() {
    let (sandbox, mut events) = with_tabs();
    let state = fs::read(sandbox.dir("state/moira/state.json")).unwrap();
    let daemon = Daemon::start(&sandbox);
    assert_eq!(opened_tab(&sandbox), "window:1");

    activate(&mut events, "window:2");
    wait_until("the second Tab is the last one", || {
        opened_tab(&sandbox) == "window:2"
    });
    activate(&mut events, "window:1");
    wait_until("the first Tab is the last one", || {
        opened_tab(&sandbox) == "window:1"
    });
    // What the user does elsewhere changes nothing for this Worktree, and neither
    // does a new daemon.
    for window in ["window:2", "window:3", "window:none"] {
        activate(&mut events, window);
    }
    wait_until("the second Tab is the last one again", || {
        opened_tab(&sandbox) == "window:2"
    });
    daemon.kill();
    drop(events);
    let mut events = sandbox.rex_events();
    let _daemon = Daemon::start(&sandbox);
    activate(&mut events, "window:4");
    wait_until("the new daemon wrote the cache", || {
        used_windows(&sandbox)[0] == "window:4"
    });
    assert_eq!(opened_tab(&sandbox), "window:2");

    // Whose Tab each one is stays in the state, which nobody touched.
    let state_now = fs::read(sandbox.dir("state/moira/state.json")).unwrap();
    assert_eq!(state_now, state);
}

#[test]
fn without_a_usable_cache_or_with_that_tab_closed_the_oldest_living_one_opens() {
    let (sandbox, _events) = with_tabs();
    let file = used_file(&sandbox);
    assert_eq!(opened_tab(&sandbox), "window:1");
    assert!(!file.exists());

    fs::create_dir_all(file.parent().unwrap()).unwrap();
    for damaged in [
        "",
        "[\"window:2\"",
        "{\"window:2\": 1}",
        "[\"window:2\", 1]",
    ] {
        fs::write(&file, damaged).unwrap();
        assert_eq!(opened_tab(&sandbox), "window:1", "{damaged}");
        assert_eq!(fs::read_to_string(&file).unwrap(), damaged);
    }

    // The third Tab was used last, and before it the second one.
    let tabs = ["window:1", "window:2", "window:3"];
    write_record(&sandbox, &json!({"worktrees": {"feature": {"tabs": tabs}}}));
    fs::write(&file, r#"["window:3", "window:2", "window:1"]"#).unwrap();
    let a = Some("session:a");
    for (first, third, expected) in [
        (a, a, "window:3"),
        (a, None, "window:1"),
        (None, None, "window:2"),
    ] {
        sandbox.rex_finds(&[("window:1", first), ("window:2", a), ("window:3", third)]);
        assert_eq!(opened_tab(&sandbox), expected);
    }
}

#[test]
fn a_damaged_cache_of_used_tabs_is_replaced() {
    let (sandbox, mut events) = with_tabs();
    fs::create_dir_all(used_file(&sandbox).parent().unwrap()).unwrap();
    fs::write(used_file(&sandbox), "damaged").unwrap();
    let _daemon = Daemon::start(&sandbox);

    activate(&mut events, "window:2");

    wait_until("the second Tab is the last one", || {
        opened_tab(&sandbox) == "window:2"
    });
}

#[test]
fn the_cache_of_used_tabs_is_written_at_most_once_a_second_and_ends_with_the_latest() {
    let (sandbox, mut events) = with_tabs();
    let _daemon = Daemon::start(&sandbox);
    let file = used_file(&sandbox);
    let mut writes = Vec::new();
    let mut look = || {
        let written = fs::metadata(&file).and_then(|file| file.modified()).ok();
        if written.is_some() && writes.last() != written.as_ref() {
            writes.extend(written);
        }
        thread::sleep(Duration::from_millis(5));
    };

    for number in 0..250 {
        activate(&mut events, &format!("window:{}", number % 7));
        look();
    }
    activate(&mut events, "window:latest");
    wait_until("the latest tab is saved", || {
        look();
        file.exists() && used_windows(&sandbox)[0] == "window:latest"
    });
    // The last write can have come after the last look.
    look();

    assert!(writes.len() >= 2, "{writes:?}");
    for pair in writes.windows(2) {
        let between = pair[1].duration_since(pair[0]).unwrap();
        // The file system's clock is a little coarse.
        assert!(between > Duration::from_millis(980), "{writes:?}");
    }
}

#[test]
fn the_tab_used_just_before_rex_ends_is_saved() {
    let (sandbox, mut events) = with_tabs();
    let mut daemon = Daemon::start(&sandbox);
    activate(&mut events, "window:1");
    wait_until("the first Tab is saved", || used_file(&sandbox).exists());

    activate(&mut events, "window:2");
    drop(events);
    let run = daemon.end();

    assert_eq!(run.code, Some(1));
    assert_eq!(used_windows(&sandbox), json!(["window:2", "window:1"]));
}

#[test]
fn the_tab_used_just_before_a_signal_ends_the_daemon_is_saved() {
    for signal in [Signal::TERM, Signal::INT, Signal::HUP] {
        let (sandbox, mut events) = with_tabs();
        let mut daemon = Daemon::start(&sandbox);
        activate(&mut events, "window:1");
        wait_until("the first Tab is saved", || used_file(&sandbox).exists());

        activate(&mut events, "window:2");
        // Nothing shows that the daemon has read it. It saves it only a second later.
        thread::sleep(Duration::from_millis(200));
        assert_eq!(used_windows(&sandbox), json!(["window:1"]));
        daemon.signal(signal);
        let run = daemon.end();

        // The signal still is what ended it.
        assert_eq!((run.stderr.as_str(), run.code), ("", None));
        assert_eq!(used_windows(&sandbox), json!(["window:2", "window:1"]));
    }
}

#[test]
fn a_signal_the_daemon_was_started_to_ignore_does_not_end_it() {
    // As `nohup` does, and a script that starts it in the background.
    for (name, signal) in [("HUP", Signal::HUP), ("INT", Signal::INT)] {
        let (sandbox, _events) = with_tabs();
        let mut command = sandbox.command("sh");
        let script = format!("trap '' {name}; exec \"$0\" \"$@\"");
        command.args(["-c", &script, env!("CARGO_BIN_EXE_moira")]);
        let mut daemon = Daemon::start_as(&sandbox, command);

        daemon.signal(signal);
        thread::sleep(Duration::from_millis(300));

        assert!(daemon.is_running(), "{name}");
    }
}

#[test]
fn a_signal_that_also_stops_the_running_check_of_tabs_is_no_error() {
    let (sandbox, mut events) = with_tabs();
    let mut daemon = Daemon::start(&sandbox);
    let only = json!({"session_id": "session:a", "window_id": "window:4"});
    let check = read_windows(&only);
    // systemd stops every process of the daemon at once.
    sandbox.reply(&check, "sleep 0.5; exit 1");
    let lines = created("window:4", "session:a") + &activated("window:2");
    events.send(lines.as_bytes());
    wait_until("the check runs", || sandbox.rex_calls().contains(&check));

    daemon.signal(Signal::TERM);
    let run = daemon.end();

    assert_eq!((run.stderr.as_str(), run.code), ("", None));
    assert_eq!(used_windows(&sandbox), json!(["window:2"]));
}

#[test]
fn a_tab_used_while_the_daemon_fails_is_saved() {
    let (sandbox, mut events) = with_tabs();
    let mut daemon = Daemon::start(&sandbox);
    let only = json!({"session_id": "session:a", "window_id": "window:4"});
    sandbox.reply(&read_windows(&only), "sleep 0.3; exit 1");

    let lines = created("window:4", "session:a") + &activated("window:2");
    events.send(lines.as_bytes());

    assert_eq!(daemon.end().code, Some(1));
    assert_eq!(used_windows(&sandbox), json!(["window:2"]));
}

#[test]
fn a_new_daemon_does_not_write_the_cache_within_a_second_of_the_last_one() {
    let (sandbox, mut events) = with_tabs();
    let written = || {
        let file = fs::metadata(used_file(&sandbox)).unwrap();
        file.modified().unwrap()
    };
    let daemon = Daemon::start(&sandbox);
    activate(&mut events, "window:1");
    wait_until("the first Tab is saved", || used_file(&sandbox).exists());
    let before = written();
    daemon.kill();
    drop(events);

    let mut events = sandbox.rex_events();
    let _daemon = Daemon::start(&sandbox);
    activate(&mut events, "window:2");
    wait_until("the second Tab is saved", || {
        used_windows(&sandbox)[0] == "window:2"
    });

    let between = written().duration_since(before).unwrap();
    assert!(between > Duration::from_millis(980), "{between:?}");
}

#[test]
fn a_cache_of_used_tabs_that_cannot_be_written_is_one_warning_and_tried_again() {
    let (sandbox, mut events) = with_tabs();
    let file = used_file(&sandbox);
    fs::create_dir_all(&file).unwrap();
    let mut daemon = Daemon::start(&sandbox);

    activate(&mut events, "window:2");
    // Long enough for more than one try.
    thread::sleep(Duration::from_millis(2500));
    let names = fs::read_dir(file.parent().unwrap()).unwrap();
    let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let left: Vec<String> = names.filter(|name| name.ends_with(".tmp")).collect();
    assert!(left.is_empty(), "{left:?}");
    fs::remove_dir(&file).unwrap();
    wait_until("the second Tab is saved", || file.is_file());
    assert_eq!(used_windows(&sandbox), json!(["window:2"]));

    drop(events);
    let log = daemon.end().stderr;
    assert_eq!(log.matches("warning: can't cache").count(), 1, "{log}");
}

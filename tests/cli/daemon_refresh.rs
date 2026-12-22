//! How `moira daemon` keeps Issues and PRs fairly fresh while a Rex app is connected.

use std::fs::{self, File};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use rustix::process::Signal;
use serde_json::{Value, json};

use crate::daemon::{Daemon, session_event};
use crate::forge;
use crate::http::{Github, Orbit, fixture};
use crate::sandbox::{EventStream, Run, Sandbox, client, read_windows, refresh, wait_until};

const MINUTE: Duration = Duration::from_secs(60);
/// Longer than the daemon takes to begin a refresh when an app connects.
const A_WHILE: Duration = Duration::from_millis(700);
/// Longer than it takes until it looks for old sources again.
const NEXT_CHECK: Duration = Duration::from_secs(11);

/// A sandbox with the Project `home/moira` on this Orbit, the default interval, and a
/// running Rex without an app.
fn sandbox(orbit: &Orbit) -> (Sandbox, EventStream) {
    sandbox_every(orbit, "60s")
}

/// The same with another interval.
fn sandbox_every(orbit: &Orbit, interval: &str) -> (Sandbox, EventStream) {
    let sandbox = crate::sandbox::sandbox(orbit);
    sandbox.refresh_every(interval);
    let events = sandbox.rex_events();
    (sandbox, events)
}

/// A client of this kind connects.
fn join(events: &mut EventStream, id: &str, kind: &str) {
    let payload = json!({"client": client(id, kind, "connected")});
    let event = json!({"type": "client_joined", "payload": payload});
    events.send(format!("{event}\n").as_bytes());
}

/// A client ends its connection.
fn leave(events: &mut EventStream, id: &str) {
    let event = json!({"type": "client_left", "payload": {"client_id": id}});
    events.send(format!("{event}\n").as_bytes());
}

/// The connection of a client drops or is back. Rex says so for each session it is
/// attached to, and not what kind of client it is.
fn connection(events: &mut EventStream, id: &str, state: &str) {
    let payload = json!({"client_id": id, "connection_state": state});
    let event = session_event("session:a", "client_connection_changed", &payload);
    events.send(event.as_bytes());
}

/// Waits until the daemon asks for my Issues, and until that refresh is over.
fn wait_for_refresh(sandbox: &Sandbox, orbit: &Orbit) {
    wait_until("Orbit is asked", || {
        orbit.server.take_paths().contains(&Orbit::mine())
    });
    for file in sandbox.source_files(".refresh.lock") {
        File::open(file).unwrap().lock().unwrap();
    }
    orbit.server.take_requests();
}

fn assert_nothing_is_fetched(orbit: &Orbit, time: Duration) {
    thread::sleep(time);
    let paths = orbit.server.take_paths();
    assert!(paths.is_empty(), "{paths:?}");
}

#[test]
fn old_sources_are_refreshed_when_an_app_connects() {
    let orbit = Orbit::start();
    let (sandbox, mut events) = sandbox(&orbit);
    let _daemon = Daemon::start(&sandbox);
    assert_nothing_is_fetched(&orbit, A_WHILE);

    // Such as moira's own calls of `rex`.
    join(&mut events, "client:cli", "cli");
    connection(&mut events, "client:cli", "connected");
    assert_nothing_is_fetched(&orbit, A_WHILE);

    join(&mut events, "client:app", "app");
    wait_for_refresh(&sandbox, &orbit);
}

#[test]
fn only_what_is_over_5_min_old_is_refreshed_unless_the_interval_is_longer() {
    thread::scope(|scope| {
        for (interval, minutes) in [("60s", 5), ("10m", 10)] {
            scope.spawn(move || {
                let orbit = Orbit::start();
                let (sandbox, _events) = sandbox_every(&orbit, interval);
                refresh(&sandbox);
                orbit.server.take_requests();
                sandbox.time_passes(minutes * MINUTE - MINUTE / 2);
                // It was connected before the daemon.
                sandbox.rex_apps(&[("client:app", "connected")]);
                let _daemon = Daemon::start(&sandbox);
                assert_nothing_is_fetched(&orbit, A_WHILE);

                sandbox.time_passes(MINUTE / 2);
                wait_for_refresh(&sandbox, &orbit);
            });
        }
    });
}

#[test]
fn without_an_interval_nothing_is_fetched() {
    let orbit = Orbit::start();
    let (sandbox, mut events) = sandbox_every(&orbit, "off");
    let daemon = Daemon::start(&sandbox);

    join(&mut events, "client:app", "app");

    assert_nothing_is_fetched(&orbit, A_WHILE);
    let log = end_after_a_while(daemon, events).stderr;
    assert_eq!(log, "error: can't reach Rex: its event stream ended\n");
}

#[test]
fn nothing_is_fetched_while_the_only_app_is_gone() {
    type Change = fn(&mut EventStream);
    let left: (Change, Change) = (
        |events| leave(events, "client:app"),
        |events| join(events, "client:new", "app"),
    );
    let lost: (Change, Change) = (
        |events| connection(events, "client:app", "lost"),
        |events| connection(events, "client:app", "connected"),
    );
    thread::scope(|scope| {
        for (go, come) in [left, lost] {
            scope.spawn(move || {
                let orbit = Orbit::start();
                let (sandbox, mut events) = sandbox(&orbit);
                refresh(&sandbox);
                sandbox.rex_apps(&[("client:app", "connected"), ("client:old", "lost")]);
                let _daemon = Daemon::start(&sandbox);
                go(&mut events);
                thread::sleep(A_WHILE);
                orbit.server.take_requests();

                sandbox.time_passes(10 * MINUTE);
                join(&mut events, "client:cli", "cli");
                assert_nothing_is_fetched(&orbit, NEXT_CHECK);

                come(&mut events);
                wait_for_refresh(&sandbox, &orbit);
            });
        }
    });
}

#[test]
fn an_app_that_stays_is_enough() {
    let orbit = Orbit::start();
    let (sandbox, mut events) = sandbox(&orbit);
    refresh(&sandbox);
    orbit.server.take_requests();
    sandbox.rex_apps(&[("client:app", "connected"), ("client:other", "connected")]);
    let _daemon = Daemon::start(&sandbox);
    leave(&mut events, "client:other");
    thread::sleep(A_WHILE);

    sandbox.time_passes(10 * MINUTE);

    wait_for_refresh(&sandbox, &orbit);
}

/// Ends the daemon after it had time for a refresh.
fn end_after_a_while(mut daemon: Daemon, events: EventStream) -> Run {
    thread::sleep(2 * A_WHILE);
    assert!(daemon.is_running());
    drop(events);
    daemon.end()
}

/// The user's shell can have one that the daemon hasn't.
#[test]
fn a_missing_token_is_logged_once_and_leaves_the_cache_as_it_was() {
    let orbit = Orbit::start();
    let github = Github::start();
    let on_orbit = crate::sandbox::sandbox(&orbit);
    let on_github = forge::sandbox(&github);
    for (sandbox, token, source) in [
        (on_orbit, "home/token", "lab (Orbit)"),
        (on_github, "home/forge-token", "127.0.0.1 (GitHub)"),
    ] {
        sandbox.refresh_every("60s");
        assert_eq!(refresh(&sandbox).code, Some(0));
        sandbox.time_passes(10 * MINUTE);
        fs::remove_file(sandbox.dir(token)).unwrap();
        let cache = || fs::read(&sandbox.source_files(".json")[0]).unwrap();
        let before = cache();
        orbit.server.take_requests();
        github.server.take_requests();

        let mut events = sandbox.rex_events();
        let daemon = Daemon::start(&sandbox);
        for app in ["client:1", "client:2", "client:3"] {
            join(&mut events, app, "app");
            thread::sleep(Duration::from_millis(200));
        }
        let log = end_after_a_while(daemon, events).stderr;

        let warning = format!("warning: {source}: can't read token_file ");
        assert_eq!(log.matches(&warning).count(), 1, "{log}");
        assert_eq!(log.lines().count(), 2, "{log}");
        assert_eq!(cache(), before);
        assert!(orbit.server.take_requests().is_empty());
        assert!(github.server.take_requests().is_empty());
    }
}

/// The error `moira list` has for the only source.
fn saved_error(sandbox: &Sandbox) -> Value {
    sandbox.moira(&["list", "--json"]).json()["sources"][0]["error"]["kind"].clone()
}

#[test]
fn a_rejected_token_is_saved_and_tried_again_only_by_the_next_daemon() {
    let orbit = Orbit::start();
    let (sandbox, mut events) = sandbox(&orbit);
    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    let daemon = Daemon::start(&sandbox);
    join(&mut events, "client:app", "app");
    wait_for_refresh(&sandbox, &orbit);
    assert_eq!(saved_error(&sandbox), "auth");
    let log = end_after_a_while(daemon, events).stderr;
    assert_eq!(log.matches("warning: lab (Orbit): ").count(), 1, "{log}");

    // The next one is at it at once, but only once.
    sandbox.rex_apps(&[]);
    let mut events = sandbox.rex_events();
    let daemon = Daemon::start(&sandbox);
    join(&mut events, "client:app", "app");
    wait_for_refresh(&sandbox, &orbit);
    daemon.kill();
    drop(events);

    // This one starts with a token that works, which is rejected later.
    orbit.server.reply(&Orbit::mine(), 200, &fixture("mine_1"));
    assert_eq!(refresh(&sandbox).code, Some(0));
    let mut events = sandbox.rex_events();
    let daemon = Daemon::start(&sandbox);
    join(&mut events, "client:app", "app");
    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    refresh(&sandbox);
    orbit.server.reply(&Orbit::mine(), 200, &fixture("mine_1"));
    orbit.server.take_requests();
    sandbox.time_passes(100 * MINUTE);
    assert_nothing_is_fetched(&orbit, NEXT_CHECK);
    daemon.kill();
    drop(events);

    let mut events = sandbox.rex_events();
    let _daemon = Daemon::start(&sandbox);
    join(&mut events, "client:app", "app");
    wait_for_refresh(&sandbox, &orbit);
    assert_eq!(saved_error(&sandbox), Value::Null);
}

#[test]
fn a_slow_refresh_does_not_hold_up_the_events() {
    let orbit = Orbit::start();
    let (sandbox, mut events) = sandbox(&orbit);
    // It takes requests but never answers.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    sandbox.bind_to_orbit("home/moira", &url);
    sandbox.refresh_every("60s");
    sandbox.worktree("home/moira", "feature");
    let mut daemon = Daemon::start(&sandbox);
    join(&mut events, "client:app", "app");
    let _request = silent.accept().unwrap();

    let only = json!({"session_id": "session:a", "window_id": "window:1"});
    sandbox.rex_windows(&only, &[("window:1", "session:a", &["home/moira.feature"])]);
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let created = json!({"window_id": "window:1", "label": "Tab"});
    let created = session_event("session:a", "window_created", &created);
    events.send(created.as_bytes());

    wait_until("the Tab is recorded", || {
        let state = sandbox.state_of("home/moira");
        state["worktrees"]["feature"]["tabs"] == json!(["window:1"])
    });
    let lock = File::open(&sandbox.source_files(".refresh.lock")[0]).unwrap();
    assert!(lock.try_lock().is_err(), "the refresh is over already");
    assert!(sandbox.rex_calls().contains(&read_windows(&only)));
    // Nor does it hold up the end.
    daemon.signal(Signal::TERM);
    assert_eq!(daemon.end().code, None);
    lock.try_lock().unwrap();
}

#[test]
fn a_config_with_a_mistake_is_logged_once_and_read_again() {
    let orbit = Orbit::start();
    let (sandbox, mut events) = sandbox(&orbit);
    let file = sandbox.dir("config/moira/config.toml");
    let config = fs::read(&file).unwrap();
    fs::write(&file, "unknown = true\n").unwrap();
    let daemon = Daemon::start(&sandbox);
    for app in ["client:1", "client:2"] {
        join(&mut events, app, "app");
        thread::sleep(A_WHILE);
    }

    fs::write(&file, config).unwrap();
    join(&mut events, "client:3", "app");
    wait_for_refresh(&sandbox, &orbit);

    let log = end_after_a_while(daemon, events).stderr;
    assert_eq!(log.matches("config.toml").count(), 1, "{log}");
}

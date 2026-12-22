//! The dashboard in a real terminal. What it shows and when it refreshes is tested where
//! its code is, with a fixed clock.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::num::NonZero;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use rustix::pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcgetattr, tcsetwinsize};

use crate::http::Orbit;
use crate::sandbox::{Sandbox, sandbox, wait_until};

const LINES: NonZero<u16> = NonZero::new(20).unwrap();
const COLUMNS: NonZero<u16> = NonZero::new(150).unwrap();

/// moira in a terminal of its own.
struct Terminal {
    child: Child,
    /// Our end of it.
    outside: File,
    /// The other one, which stays open to look at its modes.
    inside: File,
    parser: Arc<Mutex<vt100::Parser>>,
}

impl Terminal {
    fn start(sandbox: &Sandbox, args: &[&str]) -> Self {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
        let outside = openpt(flags).expect("open a terminal");
        grantpt(&outside).unwrap();
        unlockpt(&outside).unwrap();
        let inside = File::from(ioctl_tiocgptpeer(&outside, flags).unwrap());
        let size = Winsize {
            ws_row: LINES.get(),
            ws_col: COLUMNS.get(),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        tcsetwinsize(&inside, size).unwrap();
        let child = sandbox
            .command(env!("CARGO_BIN_EXE_moira"))
            .args(args)
            .stdin(Stdio::from(inside.try_clone().unwrap()))
            .stdout(Stdio::from(inside.try_clone().unwrap()))
            .stderr(Stdio::from(inside.try_clone().unwrap()))
            .spawn()
            .expect("run moira");
        let outside = File::from(outside);
        let parser = Arc::new(Mutex::new(vt100::Parser::new(LINES, COLUMNS, 0)));
        let mut output = outside.try_clone().unwrap();
        let screen = Arc::clone(&parser);
        thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(length @ 1..) = output.read(&mut bytes) {
                screen.lock().unwrap().process(&bytes[..length]);
            }
        });
        Self {
            child,
            outside,
            inside,
            parser,
        }
    }

    fn type_text(&mut self, text: &str) {
        self.outside.write_all(text.as_bytes()).unwrap();
    }

    fn screen(&self) -> String {
        self.parser.lock().unwrap().screen().contents()
    }

    fn wait_for(&self, text: &str) {
        let start = Instant::now();
        while !self.screen().contains(text) {
            let is_late = start.elapsed() > Duration::from_secs(20);
            assert!(!is_late, "it never showed {text}:\n{}", self.screen());
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn is_raw(&self) -> bool {
        let modes = tcgetattr(&self.inside).unwrap().local_modes;
        !modes.contains(LocalModes::ICANON)
    }

    /// Waits until it ended and gave the terminal back.
    fn wait(mut self) -> ExitStatus {
        let status = self.child.wait().unwrap();
        wait_until("the normal screen is back", || {
            !self.parser.lock().unwrap().screen().alternate_screen()
        });
        assert!(!self.is_raw());
        status
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // After a failed test it still runs.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn it_follows_what_changes_until_the_user_quits() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");
    let mut terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for("moira-9-guide");
    assert!(terminal.is_raw());

    // Another process makes a Worktree.
    sandbox.worktree("home/moira", "spike");
    terminal.wait_for("spike");
    // Automatic refreshes are off in the sandbox, so only `r` fetches.
    assert!(!terminal.screen().contains("Write the guide"));
    terminal.type_text("r");
    terminal.wait_for("Write the guide");

    terminal.type_text("/spike");
    terminal.wait_for("Worktrees 1");
    terminal.type_text("\rq");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_shows_the_git_state_of_a_worktree() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    let commit = |folder: &str, content: &str| {
        fs::write(sandbox.dir(folder).join("file"), content).unwrap();
        sandbox.run_in(folder, "git", &["add", "file"]);
        sandbox.commit(folder, "Change the file");
    };
    commit("home/moira", "one\n");
    sandbox.commit("home/moira", "Another");
    commit("home/moira.feature", "two\n");
    fs::write(sandbox.dir("home/moira.feature/file"), "two\nthree\n").unwrap();
    sandbox.moira_in("home/moira", &["list"]);

    let mut terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for("✗conflict ↑1 ↓2 ● +1");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_refreshes_what_is_old_by_itself() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");
    sandbox.refresh_every("60s");
    let mut terminal = Terminal::start(&sandbox, &["dashboard", "--layout", "table"]);
    terminal.wait_for("Write the guide");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn a_new_token_works_once_the_user_refreshes() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");
    let file = sandbox.dir("home/token");
    let token = fs::read_to_string(&file).unwrap();
    fs::remove_file(&file).unwrap();
    let mut terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for("moira-9-guide");
    terminal.type_text("r");
    // The message at the bottom, which comes once the refresh is over.
    terminal.wait_for("▸ lab (Orbit): can't read token_file");
    fs::write(&file, token).unwrap();
    terminal.type_text("r");
    terminal.wait_for("Write the guide");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn a_new_tab_shows_without_the_focus() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:1"))]);
    let mut terminal = Terminal::start(&sandbox, &["dashboard"]);
    terminal.wait_for("feature");
    // What a terminal sends when it loses the focus.
    terminal.type_text("\x1b[O");
    let record = ["tab", "record", "feature", "--window", "window:1"];
    sandbox.moira_in("home/moira", &record);
    terminal.wait_for("▣ 1");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_goes_on_without_rex_and_with_the_state_of_a_newer_moira() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira", &["list"]);
    let file = sandbox.dir("state/moira/state.json");
    let state = fs::read_to_string(&file).unwrap();
    let mut state: serde_json::Value = serde_json::from_str(&state).unwrap();
    let project = &mut state["projects"][sandbox.path("home/moira")];
    project["worktrees"]["feature"]["tabs"] = serde_json::json!(["window:1"]);
    fs::write(&file, state.to_string()).unwrap();
    sandbox.rex_service("inactive");

    let mut terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for("Tabs unknown");
    fs::write(&file, r#"{"version": 2, "projects": []}"#).unwrap();
    terminal.wait_for("moira was updated, restart it");
    assert!(terminal.screen().contains("feature"));
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn a_signal_gives_the_terminal_back() {
    let sandbox = Sandbox::new();
    let terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for("No Projects yet");
    let pid = Pid::from_child(&terminal.child);
    kill_process(pid, Signal::TERM).unwrap();
    assert_eq!(terminal.wait().signal(), Some(Signal::TERM.as_raw()));
}

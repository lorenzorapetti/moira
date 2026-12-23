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

use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::daemon::Daemon;
use crate::http::{Github, Linear, Orbit, USER_ID};
use crate::sandbox::{LIST_SOCKETS, STATUS, Sandbox, listed, refresh, sandbox, wait_until};
use crate::{github, linear};

const LINES: NonZero<u16> = NonZero::new(32).unwrap();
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

    /// Rex is stopped, for what has nothing to do with it.
    fn start_without_rex(sandbox: &Sandbox, args: &[&str]) -> Self {
        sandbox.rex_service("inactive");
        Self::start(sandbox, args)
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

    fn wait_until_gone(&self, text: &str) {
        wait_until(&format!("{text} is gone"), || !self.screen().contains(text));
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
    let mut terminal = Terminal::start_without_rex(&sandbox, &[]);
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

    let mut terminal = Terminal::start_without_rex(&sandbox, &[]);
    terminal.wait_for("✗conflict ↑1 ↓2 ● +1");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_starts_in_the_view_the_user_names() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let mut terminal = Terminal::start_without_rex(&sandbox, &["dashboard", "--view", "lab"]);
    // Only the views with Issues have this key.
    terminal.wait_for("everybody's");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));

    let terminal = Terminal::start_without_rex(&sandbox, &["dashboard", "--view", "nope"]);
    terminal.wait_for("there is no view \"nope\", use one of worktrees, lab");
    assert_eq!(terminal.wait().code(), Some(2));
}

#[test]
fn it_refreshes_what_is_old_by_itself() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");
    sandbox.refresh_every("60s");
    let mut terminal = Terminal::start_without_rex(&sandbox, &["dashboard", "--layout", "table"]);
    terminal.wait_for("Write the guide");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_fetches_everybodys_issues_only_once_the_user_shows_them() {
    let orbit = Orbit::start();
    orbit.has_every_issue();
    let sandbox = sandbox(&orbit);
    // Automatic refreshes are off, but this one the user asks for.
    let mut terminal = Terminal::start_without_rex(&sandbox, &[]);
    terminal.type_text("\tr");
    terminal.wait_for("Write the guide");
    assert!(!orbit.server.take_paths().contains(&Orbit::every()));
    terminal.type_text("a");
    terminal.wait_for("Rename the crate");
    let screen = terminal.screen();
    assert!(!screen.contains("Research the API"), "{screen}");
    assert_eq!(screen.matches("MOIRA-9").count(), 1, "{screen}");
    // The next refresh of my Issues doesn't lose the others, and asks for them too.
    orbit.server.take_requests();
    terminal.type_text("r");
    wait_until("everybody's Issues are fetched again", || {
        orbit.server.take_paths().contains(&Orbit::every())
    });
    terminal.type_text("a");
    terminal.wait_for("lab 2");
    terminal.type_text("a");
    terminal.wait_for("lab 3");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));

    // They are only for the dashboard.
    let issues = listed(&sandbox)["issues"].clone();
    let keys: Vec<&str> = issues
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["MOIRA-9", "MOIRA-6"]);
}

/// Such as while another moira fetches my Issues.
#[test]
fn everybodys_issues_wait_for_their_turn_with_the_tracker() {
    let orbit = Orbit::start();
    orbit.has_every_issue();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);
    let lock = File::open(&sandbox.source_files(".refresh.lock")[0]).unwrap();
    lock.lock().unwrap();
    let mut terminal = Terminal::start_without_rex(&sandbox, &[]);
    terminal.type_text("\ta");
    terminal.wait_for("everybody's");
    thread::sleep(Duration::from_millis(500));
    assert!(!terminal.screen().contains("Rename the crate"));
    lock.unlock().unwrap();
    terminal.wait_for("Rename the crate");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

/// The titles of the groups in the view of the only account, after a refresh.
fn states(sandbox: &Sandbox) -> Vec<String> {
    assert_eq!(refresh(sandbox).code, Some(0));
    shown_states(sandbox)
}

/// The same without a refresh.
fn shown_states(sandbox: &Sandbox) -> Vec<String> {
    let mut terminal = Terminal::start_without_rex(sandbox, &[]);
    terminal.wait_for(" lab ");
    terminal.type_text("\t");
    terminal.wait_for("mine");
    let screen = terminal.screen();
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
    let titles = screen.lines().filter_map(|line| line.split_once("● "));
    let names = titles.filter_map(|(_, title)| Some(title.split_once("  ")?.0.to_owned()));
    names.collect()
}

/// My Issues in Orbit, one in each of these states.
fn has_issues_in(orbit: &Orbit, states: &[&str]) {
    let issues = (20..).zip(states).map(|(number, state)| {
        let mut issue = Orbit::issue_9(state, &[USER_ID]);
        issue["identifier"] = json!(format!("MOIRA-{number}"));
        issue["url"] = json!(format!("https://orbit.example.com/tasks/{number}"));
        issue
    });
    let reply = json!({"items": issues.collect::<Vec<Value>>(), "next_cursor": null});
    orbit.server.reply(&Orbit::mine(), 200, &reply.to_string());
}

#[test]
fn the_states_of_orbit_are_in_its_order() {
    let orbit = Orbit::start();
    has_issues_in(&orbit, &["In Review", "Todo", "In Progress", "Backlog"]);
    let sandbox = sandbox(&orbit);
    // "In Progress" is mapped to a category of its kind, and keeps its own name.
    let in_order = ["Backlog", "Todo", "In Progress", "In Review"];
    assert_eq!(states(&sandbox), in_order);
}

#[test]
fn a_mapped_state_has_the_kind_of_its_category() {
    let orbit = Orbit::start();
    has_issues_in(&orbit, &["Backlog", "Todo", "In Progress"]);
    let sandbox = sandbox(&orbit);
    let config = sandbox.read_config();
    // "Review" is a category of started Issues.
    let config = config.replace("[state_map]\n", "[state_map]\nBacklog = \"Review\"\n");
    sandbox.config(&config);
    assert_eq!(states(&sandbox), ["Todo", "Backlog", "In Progress"]);
}

/// Shows only the current cycle in the view of the only account, after a refresh, and
/// returns the screen.
fn current_cycle(sandbox: &Sandbox) -> String {
    assert_eq!(refresh(sandbox).code, Some(0));
    let mut terminal = Terminal::start_without_rex(sandbox, &[]);
    terminal.wait_for(" lab ");
    terminal.type_text("\tC");
    terminal.wait_for("mine, in the current cycle");
    let screen = terminal.screen();
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
    screen
}

#[test]
fn the_current_cycle_of_orbit_is_the_one_that_goes_on_now() {
    let orbit = Orbit::start();
    let issues = [("20", "past"), ("21", "now"), ("22", "next")];
    let mut issues: Vec<Value> = issues
        .iter()
        .map(|(number, cycle)| {
            let mut issue = Orbit::issue_9("Todo", &[USER_ID]);
            issue["identifier"] = json!(format!("MOIRA-{number}"));
            issue["url"] = json!(format!("https://orbit.example.com/tasks/{number}"));
            issue["cycle_id"] = json!(cycle);
            issue
        })
        .collect();
    // One without a cycle.
    issues.push(Orbit::issue_9("Todo", &[USER_ID]));
    let reply = json!({"items": issues, "next_cursor": null});
    orbit.server.reply(&Orbit::mine(), 200, &reply.to_string());
    let cycle = |id: &str, start: &str, end: &str| json!({"id": id, "number": 1, "starts_at": start, "ends_at": end});
    let cycles = json!({"items": [
        cycle("past", "2020-01-01T00:00:00Z", "2020-01-15T00:00:00.000Z"),
        cycle("now", "2020-01-15T00:00:00.000Z", "2999-01-01T00:00:00Z"),
        cycle("next", "2999-01-01T00:00:00Z", "2999-01-15T00:00:00Z"),
    ]});
    let cycles = cycles.to_string();
    orbit.server.reply(&Orbit::cycles(), 200, &cycles);
    let screen = current_cycle(&sandbox(&orbit));
    assert!(screen.contains("lab 1 "), "{screen}");
    assert!(screen.contains("MOIRA-21"), "{screen}");
}

/// Such as one from before Orbit had them.
#[test]
fn an_orbit_without_cycles_still_has_issues() {
    let orbit = Orbit::start();
    orbit.fails(&Orbit::cycles(), 404, "not_found");
    let sandbox = sandbox(&orbit);
    assert_eq!(refresh(&sandbox).code, Some(0));
    assert_eq!(listed(&sandbox)["issues"].as_array().unwrap().len(), 2);
}

#[test]
fn the_current_cycle_of_linear_is_the_one_of_the_team() {
    let linear = Linear::start();
    let mut mine = Linear::fixture("mine");
    let issues = &mut mine["data"]["issues"]["nodes"];
    for (at, cycle) in [(0, json!({"id": "old"})), (1, json!({"id": "now"}))] {
        issues[at]["cycle"] = cycle;
        issues[at]["cycleTeam"] = json!({"activeCycle": {"id": "now"}});
    }
    let mine = mine.to_string();
    linear
        .server
        .reply(&Linear::operation("Issues"), 200, &mine);
    let screen = current_cycle(&linear::sandbox(&linear));
    assert!(screen.contains("lab 1 "), "{screen}");
    assert!(screen.contains("OPS-7"), "{screen}");
}

#[test]
fn a_hidden_state_has_no_group() {
    let orbit = Orbit::start();
    has_issues_in(&orbit, &["Backlog", "Todo", "In Progress"]);
    let sandbox = sandbox(&orbit);
    sandbox.configure_start("hidden_states = [\"Backlog\"]", "");
    // Not even when the Issue has a Worktree.
    sandbox.worktree("home/moira", "moira-20-guide");
    assert_eq!(states(&sandbox), ["Todo", "In Progress"]);
}

#[test]
fn a_hidden_state_is_hidden_among_everybodys_issues_too() {
    let orbit = Orbit::start();
    let others = [
        ("MOIRA-20", "Todo", "Rename the crate"),
        ("MOIRA-21", "Backlog", "Buy a boat"),
    ];
    let others = others.map(|(key, state, title)| {
        let mut issue = Orbit::issue_9(state, &[]);
        issue["identifier"] = json!(key);
        issue["url"] = json!(format!("https://orbit.example.com/tasks/{key}"));
        issue["title"] = json!(title);
        issue
    });
    let reply = json!({"items": others, "next_cursor": null});
    orbit.server.reply(&Orbit::every(), 200, &reply.to_string());
    let sandbox = sandbox(&orbit);
    sandbox.configure_start("hidden_states = [\"Backlog\"]", "");
    let mut terminal = Terminal::start_without_rex(&sandbox, &[]);
    terminal.type_text("\ta");
    terminal.wait_for("Rename the crate");
    let screen = terminal.screen();
    assert!(!screen.contains("Buy a boat"), "{screen}");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

/// Before the views of the accounts, the cache had no positions.
#[test]
fn issues_of_an_old_cache_come_last_within_their_kind() {
    let orbit = Orbit::start();
    has_issues_in(&orbit, &["Backlog", "In Progress", "Todo"]);
    let sandbox = sandbox(&orbit);
    assert_eq!(states(&sandbox), ["Backlog", "Todo", "In Progress"]);
    let file = &sandbox.source_files(".json")[0];
    let mut cache: Value = serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    let issue = &mut cache["issues"]["MOIRA-20"]["issue"]["Ok"];
    let position = issue.as_object_mut().unwrap().remove("position");
    assert!(position.is_some(), "{cache}");
    fs::write(file, cache.to_string()).unwrap();
    assert_eq!(shown_states(&sandbox), ["Todo", "Backlog", "In Progress"]);
}

/// Linear counts the positions of each type of state apart, and each team has its own.
#[test]
fn the_states_of_several_linear_teams_are_in_one_order() {
    let linear = Linear::start();
    let mut mine = Linear::fixture("mine");
    let issue = mine["data"]["issues"]["nodes"][0].clone();
    let states = [
        ("ENG-1", "In Review", "started", 1002.0),
        ("ENG-2", "Todo", "unstarted", 5.0),
        ("OPS-1", "in review", "started", 2.5),
        ("OPS-2", "Doing", "started", 3.0),
        ("OPS-3", "Backlog", "backlog", 9000.0),
        ("OPS-4", "Triage", "triage", 9500.0),
        // The same name with another kind.
        ("OPS-5", "Todo", "started", 1.0),
    ];
    let issues = states.map(|(key, name, state_type, position)| {
        let mut issue = issue.clone();
        issue["identifier"] = json!(key);
        issue["url"] = json!(format!("https://linear.app/lab/issue/{key}"));
        issue["state"] = json!({
            "id": key, "name": name, "type": state_type, "position": position,
        });
        issue
    });
    mine["data"]["issues"]["nodes"] = json!(issues);
    let operation = Linear::operation("Issues");
    linear.server.reply(&operation, 200, &mine.to_string());
    let sandbox = linear::sandbox(&linear);
    let in_order = ["Triage", "Backlog", "Todo", "Todo", "In Review", "Doing"];
    assert_eq!(self::states(&sandbox), in_order);
}

/// My Issues in GitHub are in the states of the fixture, and #12 is "In review".
fn has_issue_12_in_review(github: &Github) {
    let statuses = Github::fixture("to_start")["data"]["repository"]["planningStatuses"].clone();
    let mut reviewed = statuses["nodes"].as_array().unwrap().iter();
    let reviewed = reviewed.find(|status| status["name"] == "In review");
    let mut mine = Github::fixture("mine");
    mine["data"]["repository"]["planningStatuses"] = statuses.clone();
    mine["data"]["repository"]["issues"]["nodes"][1]["status"] = json!(reviewed.unwrap());
    github.answers("Issues", &mine);
}

#[test]
fn the_states_of_github_are_in_its_order_after_those_without_a_status() {
    let github = Github::start();
    has_issue_12_in_review(&github);
    let sandbox = github::sandbox(&github);
    assert_eq!(states(&sandbox), ["Open", "Todo", "In review"]);
}

/// GitHub answers a change without the list of its statuses.
#[test]
fn a_started_github_issue_keeps_its_place() {
    let github = Github::start();
    has_issue_12_in_review(&github);
    github::has_issue_42_in(&github, Some("Todo"), &[]);
    let sandbox = github::sandbox(&github);
    assert_eq!(refresh(&sandbox).code, Some(0));
    let run = sandbox.moira_in("home/moira", &["start", "#42"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(shown_states(&sandbox), ["Open", "In progress", "In review"]);
}

/// This long ago, as the Trackers write a time.
fn time_before_now(time: Duration) -> String {
    let then = OffsetDateTime::now_utc() - time;
    then.format(&Rfc3339).expect("it is a time of this era")
}

/// A bit more than two hours.
const TWO_HOURS: Duration = Duration::from_secs(2 * 60 * 60 + 60);

/// Refreshes, and waits until the view of the only account shows `always`. What is in
/// `of_everybody` must only be there once it shows everybody's Issues.
fn wait_for_facts(sandbox: &Sandbox, always: &[&str], of_everybody: &[&str]) {
    assert_eq!(refresh(sandbox).code, Some(0));
    let mut terminal = Terminal::start_without_rex(sandbox, &["dashboard", "--view", "lab"]);
    for text in always {
        terminal.wait_for(text);
    }
    let screen = terminal.screen();
    for text in of_everybody {
        assert!(!screen.contains(text), "{screen}");
    }
    terminal.type_text("a");
    for text in of_everybody {
        terminal.wait_for(text);
    }
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_shows_what_else_linear_says_about_an_issue() {
    let linear = Linear::start();
    let mut mine = Linear::fixture("mine");
    mine["data"]["issues"]["nodes"][0]["updatedAt"] = json!(time_before_now(TWO_HOURS));
    let operation = Linear::operation("Issues");
    linear.server.reply(&operation, 200, &mine.to_string());
    let sandbox = linear::sandbox(&linear);
    wait_for_facts(&sandbox, &["↑ high", "2h ago", "bug +1"], &["Ada Lovelace"]);
}

#[test]
fn it_shows_what_else_orbit_says_about_an_issue() {
    let orbit = Orbit::start();
    orbit.has_every_issue();
    let mut mine: Value = serde_json::from_str(&crate::http::fixture("mine_1")).unwrap();
    mine["items"][0]["updated_at"] = json!(time_before_now(TWO_HOURS));
    orbit.server.reply(&Orbit::mine(), 200, &mine.to_string());
    let sandbox = sandbox(&orbit);
    // Orbit knows labels and people by their IDs.
    wait_for_facts(&sandbox, &["↑ high", "2h ago", "bug +1"], &["Grace Hopper"]);
}

/// It has no priorities.
#[test]
fn it_shows_what_else_github_says_about_an_issue() {
    let github = Github::start();
    let mut mine = Github::fixture("mine");
    let issues = &mut mine["data"]["repository"]["issues"];
    issues["nodes"][0]["updatedAt"] = json!(time_before_now(TWO_HOURS));
    github.answers("Issues", &mine);
    let sandbox = github::sandbox(&github);
    wait_for_facts(&sandbox, &["2h ago", "bug +1"], &["octocat +1"]);
}

#[test]
fn it_opens_an_issue_in_the_browser() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");
    refresh(&sandbox);
    let url = listed(&sandbox)["worktrees"][0]["issue"]["url"].clone();
    let call = format!("xdg-open {}", url.as_str().unwrap());
    sandbox.reply(&call, "exit 0");
    let mut terminal = Terminal::start_without_rex(&sandbox, &["dashboard", "--layout", "detail"]);
    terminal.wait_for("Tab & sync");
    terminal.wait_for("Write the guide");
    terminal.type_text("O");
    terminal.wait_for("▸ Opening https://");
    wait_until("the browser opened", || sandbox.calls().contains(&call));

    sandbox.reply(&call, "exit 3");
    terminal.type_text("O");
    terminal.wait_for("xdg-open failed");
    // There is no Forge here.
    terminal.type_text("o");
    terminal.wait_for("▸ No PR for this branch");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_warns_of_a_done_issue_until_its_commits_are_merged() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "research");
    let folder = "home/moira.research";
    sandbox.moira_in(folder, &["link", "MOIRA-3"]);
    refresh(&sandbox);
    let mut terminal = Terminal::start_without_rex(&sandbox, &["dashboard", "--layout", "detail"]);
    terminal.wait_for("Research the API");
    assert!(!terminal.screen().contains("The Issue is done"));

    fs::write(sandbox.dir(folder).join("notes"), "one\n").unwrap();
    sandbox.run_in(folder, "git", &["add", "notes"]);
    sandbox.commit(folder, "Take notes");
    terminal.wait_for("⚠ The Issue is done, but there are commits outside the default branch");

    // Then the commit itself still isn't there, but its change is.
    sandbox.run_in(
        "home/moira",
        "git",
        &["merge", "--squash", "--quiet", "research"],
    );
    sandbox.commit("home/moira", "Notes");
    wait_until("the warning is gone", || {
        !terminal.screen().contains("The Issue is done")
    });
    assert!(terminal.screen().contains("ahead    ↑1 commit"));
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
    let mut terminal = Terminal::start_without_rex(&sandbox, &[]);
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
    sandbox.reply(STATUS, "echo '{}'");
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
    terminal.type_text("\r");
    terminal.wait_for("▸ moira was updated, restart it");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

/// The call that has the plugin open the Tab of this branch.
fn hand_off(sandbox: &Sandbox, project: &str, branch: &str, session: Option<&str>) -> String {
    let mut args = json!({
        "as_branch": true,
        "no_hooks": true,
        "project": sandbox.path(project),
        "target": branch,
    });
    if let Some(session) = session {
        args["session"] = json!(session);
    }
    format!("rex --autostart=false do moira_open --json --args {args}")
}

/// A sandbox with my Issues, of which MOIRA-9 can be started. Rex runs.
fn sandbox_to_start(orbit: &Orbit) -> Sandbox {
    orbit.has_issue_9();
    let sandbox = sandbox(orbit);
    assert_eq!(refresh(&sandbox).code, Some(0));
    sandbox.rex_service("active");
    sandbox.reply(STATUS, "echo '{}'");
    sandbox
}

/// The dashboard with MOIRA-9 selected in the view of its account.
fn at_issue_9(sandbox: &Sandbox) -> Terminal {
    let mut terminal = Terminal::start(sandbox, &[]);
    terminal.wait_for(" lab ");
    terminal.type_text("\t");
    terminal.wait_for("▌ MOIRA-9");
    terminal
}

const BRANCH: &str = "moira-9-write-the-guide";

#[test]
fn enter_goes_to_the_tab_of_a_worktree() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:1"))]);
    let record = ["tab", "record", "feature", "--window", "window:1"];
    sandbox.moira_in("home/moira", &record);
    let call = hand_off(&sandbox, "home/moira", "feature", None);
    sandbox.reply(&call, "echo '{\"window_id\":\"window:1\"}'");
    let mut terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for("▣ 1");
    terminal.type_text("\r");
    terminal.wait_for("▸ Opened feature");
    assert!(sandbox.rex_calls().contains(&call));

    // What the plugin couldn't do.
    sandbox.reply(&call, "echo '{\"warnings\":[\"no Rex app is connected\"]}'");
    terminal.type_text("\r");
    terminal.wait_for("▸ no Rex app is connected");

    // The user cancelled what it asked.
    sandbox.reply(&call, "echo null");
    terminal.type_text("\r");
    terminal.wait_for("▸ feature got no Tab, and its Worktree stays");

    // A row can be older than what the user did elsewhere. The branch is still there,
    // and gets no Worktree again.
    sandbox.run_in(
        "home/moira",
        "git",
        &["worktree", "remove", "../moira.feature"],
    );
    terminal.type_text("\r");
    terminal.wait_for("▸ The Worktree feature isn't there any more");
    assert!(!sandbox.dir("home/moira.feature").exists());
}

#[test]
fn without_rex_the_start_dialog_still_makes_a_worktree() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    sandbox.rex_service("inactive");
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("\r");
    terminal.wait_for(BRANCH);
    terminal.type_text("-now\r");
    terminal.wait_for(&format!("▸ Created Worktree {BRANCH}-now"));
    let screen = terminal.screen();
    assert!(
        screen.contains("▸ Moved MOIRA-9 to In Progress"),
        "{screen}"
    );
    assert!(
        screen.contains("▸ MOIRA-9 is already assigned to you"),
        "{screen}"
    );
    assert!(
        screen.contains("▸ can't open a Tab: Rex isn't running"),
        "{screen}"
    );
    let branch = format!("{BRANCH}-now");
    assert!(sandbox.dir(&format!("home/moira.{branch}")).exists());
    let state = sandbox.state_of("home/moira");
    assert_eq!(state, json!({"worktrees": {branch: {"issue": "MOIRA-9"}}}));
    assert_eq!(orbit.take_changes().len(), 1);
    // It has a row at once, which only a new reading gives it.
    terminal.type_text("\x1b[Z");
    terminal.wait_for("▌ moira-9-write-the-guide-now");
}

#[test]
fn a_project_without_a_session_gets_the_one_the_user_chooses() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    sandbox.rex_windows(&json!({}), &[]);
    let sessions = json!({"sessions": [
        {"session_id": "session:a", "label": "work"},
        {"session_id": "session:b", "label": "notes"},
    ]});
    let list = "rex --autostart=false api call session.list";
    sandbox.reply(list, &format!("echo '{sessions}'"));
    let call = hand_off(&sandbox, "home/moira", BRANCH, Some("session:a"));
    sandbox.reply(&call, "echo '{\"window_id\":\"window:1\"}'");
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("\r");
    terminal.wait_for(BRANCH);
    terminal.type_text("\r");
    terminal.wait_for("Session for moira");
    let screen = terminal.screen();
    assert!(screen.contains("▌ New session"), "{screen}");
    assert!(sandbox.dir(&format!("home/moira.{BRANCH}")).exists());
    // Leaving it opens nothing, and the next time it asks again.
    terminal.type_text("\x1b");
    terminal.wait_for("got no Tab, and its Worktree stays");
    // Its row has the Worktree by now.
    terminal.wait_for("● In Progress  2 issues");
    terminal.type_text("\r");
    terminal.wait_for("Session for moira");
    terminal.type_text("j\r");
    terminal.wait_for(&format!("▸ Opened {BRANCH}"));
    assert!(sandbox.rex_calls().contains(&call));

    // The plugin would make a Worktree again that went away before the answer.
    terminal.type_text("\r");
    terminal.wait_for("Session for moira");
    let hand_offs = || {
        let mut calls = sandbox.rex_calls();
        calls.retain(|made| *made == call);
        calls.len()
    };
    let before = hand_offs();
    let folder = format!("../moira.{BRANCH}");
    sandbox.run_in("home/moira", "git", &["worktree", "remove", &folder]);
    terminal.type_text("j\r");
    terminal.wait_for(&format!("▸ The Worktree {BRANCH} isn't there any more"));
    assert_eq!(hand_offs(), before);
}

/// Another Project, `home/other`, with the same scope.
fn share_the_scope(sandbox: &Sandbox) {
    share_the_scope_unfetched(sandbox);
    assert_eq!(refresh(sandbox).code, Some(0));
}

/// The same, but nothing is fetched for it yet.
fn share_the_scope_unfetched(sandbox: &Sandbox) {
    sandbox.repo("home/other");
    let path = sandbox.path("home/other");
    let config = sandbox.read_config();
    let table = format!("[project.{path:?}]\naccount = \"lab\"\nscope = [\"MOIRA\"]\n");
    sandbox.config(&format!("{config}{table}"));
}

#[test]
fn a_shared_issue_never_gets_a_second_worktree() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    share_the_scope(&sandbox);
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("\r");
    terminal.wait_for(BRANCH);
    terminal.type_text("\r");
    terminal.wait_for("Choose the Project first");
    let screen = terminal.screen();
    assert!(screen.contains("○ moira"), "{screen}");
    assert!(screen.contains("○ other"), "{screen}");

    // Another process is faster, in the other Project.
    sandbox.worktree("home/other", "moira-9-guide");
    orbit.server.take_requests();
    terminal.type_text("\x1b[A\x1b[A\r");
    terminal.wait_for("▸ MOIRA-9 got a Worktree in the meantime: moira-9-guide in other");
    assert!(!sandbox.dir(&format!("home/moira.{BRANCH}")).exists());
    assert!(orbit.take_changes().is_empty());

    // Now its row leads there.
    terminal.wait_for("moira-9-guide  ");
    sandbox.rex_service("inactive");
    terminal.type_text("\r");
    terminal.wait_for("▸ can't open a Tab: Rex isn't running");
    assert!(!sandbox.dir(&format!("home/moira.{BRANCH}")).exists());
}

#[test]
fn a_shared_issue_leads_to_a_worktree_in_a_project_not_fetched_yet() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    share_the_scope_unfetched(&sandbox);
    sandbox.worktree("home/other", "moira-9-guide");
    sandbox.rex_service("inactive");
    let mut terminal = at_issue_9(&sandbox);
    terminal.wait_for("moira-9-guide  ");
    terminal.type_text("\r");
    terminal.wait_for("▸ can't open a Tab: Rex isn't running");
    assert!(!sandbox.dir(&format!("home/moira.{BRANCH}")).exists());
}

#[test]
fn a_shared_issue_gets_its_worktree_in_the_chosen_project() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    share_the_scope(&sandbox);
    sandbox.rex_service("inactive");
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("\r");
    terminal.wait_for(BRANCH);
    terminal.type_text("jj\r");
    terminal.wait_for(&format!("▸ Created Worktree {BRANCH}"));
    assert!(sandbox.dir(&format!("home/other.{BRANCH}")).exists());
    assert!(!sandbox.dir(&format!("home/moira.{BRANCH}")).exists());
}

#[test]
fn hooks_nobody_approved_wait_for_the_user() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    sandbox.rex_service("inactive");
    sandbox.project_hooks("home/moira", "pre-start = \"touch ran\"\n");
    sandbox.run_in("home/moira", "git", &["add", ".config"]);
    sandbox.commit("home/moira", "Add hooks");
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("\r");
    terminal.wait_for(BRANCH);
    terminal.type_text("\r");
    terminal.wait_for("pre-start: touch ran");
    let folder = format!("home/moira.{BRANCH}");
    assert!(!sandbox.dir(&folder).exists());
    // None is selected, so that a stray key never runs them.
    terminal.type_text("\rj\r");
    terminal.wait_for("▸ Created Worktree");
    assert!(sandbox.dir(&folder).join("ran").exists());
}

#[test]
fn a_branch_that_cannot_be_made_comes_back_to_the_dialog() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("\r");
    terminal.wait_for(BRANCH);
    terminal.type_text("..x\r");
    terminal.wait_for(&format!("{BRANCH}..x isn't a branch name"));
    // The branch of another Issue isn't taken over either.
    sandbox.worktree("home/moira", "taken");
    sandbox.moira_in("home/moira.taken", &["link", "MOIRA-3"]);
    terminal.type_text("\x15taken\r");
    terminal.wait_for("is linked to MOIRA-3");
    // Nor is a Worktree that is there for something else.
    sandbox.worktree("home/moira", "spike");
    terminal.type_text("\x15spike\r");
    terminal.wait_for("spike already has a Worktree");
    let state = sandbox.state_of("home/moira");
    assert_eq!(state["worktrees"], json!({"taken": {"issue": "MOIRA-3"}}));
}

#[test]
fn the_start_dialog_suggests_the_name_of_linear() {
    let linear = Linear::start();
    linear.replies("SuggestedBranch", "branch");
    let sandbox = linear::sandbox(&linear);
    assert_eq!(refresh(&sandbox).code, Some(0));
    let suggested = Linear::fixture("branch")["data"]["issue"]["branchName"].clone();
    let mut terminal = Terminal::start_without_rex(&sandbox, &[]);
    terminal.wait_for(" lab ");
    terminal.type_text("\t");
    terminal.wait_for("▌ ENG-12");
    terminal.type_text("\r");
    terminal.wait_for(suggested.as_str().unwrap());

    // Without it, the title has to do.
    terminal.type_text("\x1b");
    terminal.wait_until_gone("cancel");
    let operation = Linear::operation("SuggestedBranch");
    linear.server.reply(&operation, 500, "");
    terminal.type_text("\r");
    terminal.wait_for("The Tracker suggested no name");
    terminal.wait_for("branch   eng-12-");
}

#[test]
fn s_starts_an_issue_and_says_how_each_part_went() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("s");
    terminal.wait_for("▸ Moved MOIRA-9 to In Progress");
    terminal.wait_for("▸ MOIRA-9 is already assigned to you");
    // The row says so without a refresh.
    terminal.wait_until_gone("● Todo");

    orbit.fails(&Orbit::issue("MOIRA-9"), 404, "not_found");
    terminal.type_text("s");
    terminal.wait_for("can't Start MOIRA-");
}

#[test]
fn s_does_not_guess_between_projects_that_start_an_issue_differently() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    share_the_scope(&sandbox);
    let config = sandbox.read_config();
    // The table of the other Project is the last one.
    sandbox.config(&format!("{config}start_state = \"In Review\"\n"));
    orbit.server.take_requests();
    let mut terminal = at_issue_9(&sandbox);
    terminal.type_text("s");
    terminal.wait_for("▸ moira, other share MOIRA-9 and Start it differently");
    assert!(orbit.take_changes().is_empty());
}

#[test]
fn it_says_when_rex_runs_without_the_daemon() {
    let note = "daemon not running";
    let sandbox = Sandbox::new();
    let _events = sandbox.rex_events();
    let mut terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for(note);

    let daemon = Daemon::start(&sandbox);
    terminal.wait_until_gone(note);
    daemon.kill();
    terminal.wait_for(note);

    // While it stops, nobody can tell whether it runs.
    sandbox.rex_service("deactivating");
    terminal.wait_until_gone(note);
    sandbox.rex_service("active");
    terminal.wait_for(note);
    sandbox.rex_service("inactive");
    terminal.wait_until_gone(note);
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

#[test]
fn it_says_that_the_daemon_is_missing_next_to_open_tabs() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:1"))]);
    let record = ["tab", "record", "feature", "--window", "window:1"];
    sandbox.moira_in("home/moira", &record);
    let mut terminal = Terminal::start(&sandbox, &[]);
    terminal.wait_for("▣ 1");
    terminal.wait_for("daemon not running");
    terminal.type_text("q");
    assert_eq!(terminal.wait().code(), Some(0));
}

/// Both start with the session, so the daemon can start while Rex is asked.
#[test]
fn it_never_misses_a_daemon_that_starts_during_the_check() {
    let sandbox = Sandbox::new();
    sandbox.rex_service("active");
    let answer = sandbox.dir("fakes/answer");
    let script = format!(
        "while [ ! -e '{}' ]; do sleep 0.02; done; echo '{{}}'",
        answer.display()
    );
    sandbox.reply(STATUS, &script);
    let terminal = Terminal::start(&sandbox, &[]);
    wait_until("it asks Rex", || {
        sandbox.rex_calls().iter().any(|call| call == STATUS)
    });

    // As a daemon has it.
    fs::create_dir_all(sandbox.dir("runtime/moira")).unwrap();
    let lock = File::create(sandbox.dir("runtime/moira/daemon.lock")).unwrap();
    lock.lock().unwrap();
    File::create(&answer).unwrap();
    // The next check is later than this.
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        let screen = terminal.screen();
        assert!(!screen.contains("daemon not running"), "{screen}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn it_never_calls_a_stopped_rex() {
    let sandbox = Sandbox::new();
    let terminal = Terminal::start_without_rex(&sandbox, &[]);
    // The second time, it knows the answer of the first.
    wait_until("it asked twice whether Rex runs", || {
        let calls = sandbox.calls();
        calls.iter().filter(|call| *call == LIST_SOCKETS).count() > 1
    });
    let screen = terminal.screen();
    assert!(!screen.contains("daemon not running"), "{screen}");
    assert_eq!(sandbox.rex_calls(), [""; 0]);
}

#[test]
fn a_signal_gives_the_terminal_back() {
    let sandbox = Sandbox::new();
    let terminal = Terminal::start_without_rex(&sandbox, &[]);
    terminal.wait_for("No Projects yet");
    let pid = Pid::from_child(&terminal.child);
    kill_process(pid, Signal::TERM).unwrap();
    assert_eq!(terminal.wait().signal(), Some(Signal::TERM.as_raw()));
}

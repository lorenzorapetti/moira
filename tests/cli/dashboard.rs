//! The dashboard, a block of the plugin. Plain Lua 5.1 runs it with a stand-in for Rex
//! (`tests/plugin/block.lua`), which takes keys and returns what the block draws. It calls
//! the real `moira`.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::symlink;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::forge::{self, forge_config, none, page, pr_with, reply, set_origin};
use crate::github;
use crate::http::{Github, Orbit, USER_ID};
use crate::sandbox::{Sandbox, refresh, sandbox, share_the_scope};

const WAITS: char = '◆';
const SPINNER: [char; 6] = ['⠋', '⠙', '⠸', '⠴', '⠦', '⠇'];
const OPEN: char = '\u{f407}';
const DRAFT: char = '\u{f4dd}';
const MERGED: char = '\u{f419}';
const CLOSED: char = '\u{f4dc}';
const PASSED: char = '\u{f00c}';
const FAILED: char = '\u{f00d}';
const RUNNING: char = '◌';
const APPROVED: char = '\u{f164}';
const CHANGES: char = '\u{f040}';
const CONFLICT: char = '\u{f071}';

/// What a block shows: each cell and its style.
pub struct Screen(Vec<Vec<(char, Value)>>);

impl Screen {
    fn lines(&self) -> Vec<String> {
        let line = |row: &Vec<(char, Value)>| row.iter().map(|cell| cell.0).collect::<String>();
        let lines = self.0.iter().map(line);
        lines.map(|line| line.trim_end().to_owned()).collect()
    }

    pub fn text(&self) -> String {
        self.lines().join("\n")
    }

    pub fn has(&self, text: &str) -> bool {
        self.lines().iter().any(|line| line.contains(text))
    }

    /// Whether the spinner at the top turns.
    fn is_updating(&self) -> bool {
        self.lines()[0].contains(SPINNER)
    }

    /// The row and the column where this text starts, from 0.
    fn find(&self, text: &str) -> (usize, usize) {
        let found = self.lines().iter().enumerate().find_map(|(y, line)| {
            let at = line.find(text)?;
            Some((y, line[..at].chars().count()))
        });
        found.unwrap_or_else(|| panic!("no {text:?} in\n{}", self.text()))
    }

    /// The style of this text.
    pub fn style(&self, text: &str) -> &Value {
        let (y, x) = self.find(text);
        &self.0[y][x].1
    }

    /// The glyphs of the PR at the right end of the row with this text, each with its color.
    /// One that isn't there is a space.
    fn pr(&self, text: &str) -> Vec<(char, &str)> {
        let row = &self.0[self.find(text).0];
        let places = [7, 5, 3].map(|from_end| &row[row.len() - from_end]);
        let glyphs = places.iter();
        glyphs
            .map(|(letter, style)| (*letter, color(style)))
            .collect()
    }

    /// The titles of the groups, or of the columns.
    fn groups(&self) -> Vec<&'static str> {
        const TITLES: [&str; 6] = [
            "Needs you",
            "An agent is on it",
            "In progress",
            "Waiting for others",
            "Ready to start",
            "Finished",
        ];
        let lines = self.lines();
        let titles = lines.iter().filter_map(|line| line.strip_prefix(" ● "));
        titles
            .map(|line| {
                *TITLES
                    .iter()
                    .find(|title| line.starts_with(**title))
                    .unwrap()
            })
            .collect()
    }
}

/// The name of a color, and `dim` for the grey one.
pub fn color(style: &Value) -> &str {
    match &style["fg"] {
        Value::String(name) => name,
        Value::Null => "",
        _ => "dim",
    }
}

/// The block in a sandbox. Its time only passes in `wait`.
pub struct Block {
    lua: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// Rex without any session.
pub fn no_sessions() -> Value {
    json!({"session.list": {"ok": {"sessions": []}}})
}

impl Block {
    /// Opens it with these options, and waits until what it shows is up to date.
    pub fn open(sandbox: &Sandbox, options: &Value, replies: &Value) -> Self {
        let mut block = Self::start(sandbox, options, replies);
        block.until(|screen| !screen.is_updating());
        block
    }

    pub fn inbox(sandbox: &Sandbox) -> Self {
        Self::open(sandbox, &json!({}), &no_sessions())
    }

    fn start(sandbox: &Sandbox, options: &Value, replies: &Value) -> Self {
        let bin = sandbox.dir("fakes/bin/moira");
        if !bin.exists() {
            symlink(env!("CARGO_BIN_EXE_moira"), bin).expect("link moira");
        }
        let mut lua = sandbox
            .command("lua")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/plugin/block.lua"
            ))
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/lua"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the suite needs Lua 5.1 with dkjson: run it in `devenv shell`");
        let mut stdin = lua.stdin.take().unwrap();
        writeln!(stdin, "{}", json!({"options": options, "replies": replies})).unwrap();
        let stdout = BufReader::new(lua.stdout.take().unwrap());
        Self { lua, stdin, stdout }
    }

    pub fn answer(&mut self, event: &Value) -> Value {
        // The answer is missing if it broke, and why is on stderr.
        let _ = writeln!(self.stdin, "{event}");
        let mut answer = String::new();
        self.stdout.read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).expect("the block still runs")
    }

    fn send(&mut self, event: &Value) -> Screen {
        let answer = self.answer(event);
        let rows = answer["rows"].as_array().expect("the block is open");
        let cells = |row: &Value| {
            let parts = row.as_array().unwrap().iter();
            let cells = parts.flat_map(|part| {
                let letters = part[0].as_str().unwrap().chars();
                letters.map(|letter| (letter, part[1].clone()))
            });
            cells.collect()
        };
        Screen(rows.iter().map(cells).collect())
    }

    pub fn size(&mut self, width: usize, height: usize) -> Screen {
        self.send(&json!({"size": [width, height]}))
    }

    pub fn screen(&mut self) -> Screen {
        self.wait(0.0)
    }

    pub fn key(&mut self, key: &str) -> Screen {
        let is_text = key.chars().count() == 1;
        self.send(&json!({"key": key, "text": is_text.then_some(key)}))
    }

    /// Runs one of the block's actions from Rex's palette.
    pub fn action(&mut self, name: &str) -> Screen {
        self.send(&json!({"action": name}))
    }

    fn keys(&mut self, keys: &str) -> Screen {
        for key in keys.chars() {
            self.key(&key.to_string());
        }
        self.screen()
    }

    /// Selects the row with this title. A click on the selected one would open it.
    pub fn select(&mut self, title: &str) {
        let screen = self.screen();
        let (y, _) = screen.find(title);
        if screen.0[y][0].0 != '▌' {
            self.click(title);
        }
    }

    fn click(&mut self, text: &str) -> Screen {
        let (y, x) = self.screen().find(text);
        let press = json!({"kind": "press", "button": "left", "x": x + 1, "y": y + 1});
        self.send(&json!({"mouse": press}))
    }

    pub fn wait(&mut self, seconds: f64) -> Screen {
        self.send(&json!({"wait": seconds}))
    }

    /// Rex answers this from now on.
    fn rex_says(&mut self, replies: &Value) {
        self.send(&json!({"replies": replies}));
    }

    /// Lets time pass until the screen is as it should be. What runs in the background
    /// takes its real time.
    pub fn until(&mut self, is_there: impl Fn(&Screen) -> bool) -> Screen {
        let start = Instant::now();
        loop {
            let screen = self.wait(0.25);
            if is_there(&screen) {
                return screen;
            }
            let text = screen.text();
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it shows\n{text}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn until_it_has(&mut self, text: &str) -> Screen {
        self.until(|screen| screen.has(text))
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        let _ = self.lua.kill();
        let _ = self.lua.wait();
    }
}

/// Rex with one session, which has these tabs. Each has a terminal with a program that
/// reported these states.
fn tabs(tabs: &[(&str, &[Value])]) -> Value {
    let mut replies = json!({
        "session.list": {"ok": {"sessions": [{"session_id": "session:a"}]}},
    });
    let mut windows = Vec::new();
    for (window, records) in tabs {
        let block = window.replace("window", "block");
        windows.push(json!({"window_id": window, "layers": [{"blocks": [
            {"block_id": block, "creator_name": "com.superlogical.terminal"},
        ]}]}));
        replies[format!("program_status {block}")] = json!({"ok": {"records": records}});
        replies[format!("process {block}")] = json!({"ok": {
            "foreground": {"pid": 7, "name": "claude"},
            "ancestors": [],
            "child": {"pid": 5, "name": "fish"},
        }});
    }
    replies["session.view session:a"] = json!({"ok": {"windows": windows}});
    replies
}

/// What an agent that still runs reported. Its process has another name by now, as after
/// an exec.
fn agent(state: &str) -> Value {
    let owner = json!({"pid": 7, "name": "node"});
    json!({"state": state, "app": "Claude", "msg": "May I run it?", "owner": owner})
}

/// A sandbox where `home/moira` has my Issues MOIRA-9 and MOIRA-6, and Worktrees with the
/// branches `login`, `rotate-keys` and `unpushed`, whose PRs are on this GitHub. The first
/// has the tabs `window:1` and `window:2`.
fn full_sandbox(orbit: &Orbit, github: &Github) -> Sandbox {
    let sandbox = forge::sandbox(github);
    let forge = forge_config(&sandbox, &github.server.url);
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    sandbox.config(&format!("{}{forge}", sandbox.read_config()));
    set_origin(&sandbox, "git@127.0.0.1:acme/shop.git");
    assert_eq!(refresh(&sandbox).code, Some(0));
    sandbox.rex_service("active");
    sandbox.reply("rex --autostart=false api call server.status", "echo '{}'");
    let a = Some("session:a");
    sandbox.rex_finds(&[("window:1", a)]);
    sandbox.rex_finds(&[("window:2", a), ("window:1", a)]);
    for window in ["window:1", "window:2"] {
        let args = ["tab", "record", "login", "--window", window];
        let run = sandbox.moira_in("home/moira", &args);
        assert_eq!(run.code, Some(0), "{run:?}");
    }
    sandbox
}

fn has_prs(github: &Github, first: Value, second: Value) {
    let reply = reply([first, second, none()]);
    let operation = Github::operation("PullRequests");
    github.server.reply(&operation, 200, &reply.to_string());
}

/// The checks of a PR with one in this state.
fn checks(state: &str) -> Value {
    let check = json!({
        "__typename": "StatusContext",
        "context": "tests",
        "state": state,
        "createdAt": "2026-12-22T13:14:24Z",
    });
    let page = json!({"hasNextPage": false, "endCursor": null});
    json!({"contexts": {"nodes": [check], "pageInfo": page}})
}

/// The checks of a PR with one that was cancelled.
fn cancelled_checks() -> Value {
    let mut checks = checks("SUCCESS");
    checks["contexts"]["nodes"][0] = json!({
        "__typename": "CheckRun",
        "name": "tests",
        "status": "COMPLETED",
        "conclusion": "CANCELLED",
        "startedAt": "2026-12-22T13:14:24Z",
    });
    checks
}

/// The call that has the plugin open something.
fn open_call(args: &Value) -> String {
    format!("rex --autostart=false do moira_open --json --block=block:dashboard --args={args}")
}

fn issue_9_args(sandbox: &Sandbox) -> Value {
    let project = sandbox.path("home/moira");
    json!({"target": "MOIRA-9", "project": project, "projects": [project], "ask_branch": true})
}

/// A Worktree of each kind, and the Issues without one.
#[test]
fn the_inbox_has_what_needs_me_first() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let conflict = pr_with(&json!({"mergeable": "CONFLICTING"}));
    let merged = pr_with(&json!({"title": "Rotate the keys", "state": "MERGED"}));
    has_prs(&github, page(&[conflict], None), page(&[merged], None));
    let sandbox = full_sandbox(&orbit, &github);
    let mut block = Block::inbox(&sandbox);
    insta::assert_snapshot!(block.size(90, 20).text());
    // No room for the details, which are there from 110 columns on.
    assert!(!block.size(109, 20).has("→"));
    assert!(block.size(110, 20).has("→ the PR has conflicts"));
}

#[test]
fn the_details_of_a_worktree_and_of_an_issue() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    for number in 1..=6 {
        sandbox.commit("home/moira.login", &format!("Commit {number}"));
    }
    let replies = tabs(&[("window:1", &[agent("blocked")])]);
    let mut block = Block::open(&sandbox, &json!({}), &replies);
    block.size(200, 40);
    let screen = block.until_it_has("Commit 6");
    for fact in [
        "→ an agent waits for you",
        "Claude waits for you",
        "May I run it?",
        "number    #51",
        "checks    running",
        "review    required",
        "merging   no conflicts",
        "branch    login",
        "tabs      1 open",
        "Commit 2",
    ] {
        assert!(screen.has(fact), "no {fact:?} in\n{}", screen.text());
    }
    // Only the last five.
    assert!(!screen.has("Commit 1"));
    assert!(!screen.has("changed"));

    block.select("Write the guide");
    let screen = block.screen();
    for fact in [
        "→ nobody started it yet",
        "key       MOIRA-9",
        "state     Todo",
        "priority  high",
        "labels    bug, api",
        "assignee  Ada Lovelace",
    ] {
        assert!(screen.has(fact), "no {fact:?} in\n{}", screen.text());
    }
}

#[test]
fn a_mismatch_is_in_the_details() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let args = ["link", "MOIRA-6"];
    let run = sandbox.moira_in("home/moira.rotate-keys", &args);
    assert_eq!(run.code, Some(0), "{run:?}");
    let mut block = Block::inbox(&sandbox);
    block.size(160, 40);
    let screen = block.key("G");
    assert!(screen.has("→ the PR is merged: clean it up"));
    assert!(screen.has("⚠ The PR was merged, but the Issue isn't done"));
}

#[test]
fn an_issue_that_its_tracker_does_not_have_is_said() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "research");
    let run = sandbox.moira_in("home/moira.research", &["link", "MOIRA-3"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    orbit.fails(&Orbit::issue("MOIRA-3"), 404, "not_found");
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(160, 30);
    block.select("research");
    let screen = block.screen();
    assert!(screen.has("key       MOIRA-3"), "{}", screen.text());
    assert!(!screen.has("never fetched"), "{}", screen.text());
    assert_eq!(color(screen.style("Orbit has no Issue MOIRA-3")), "red");
}

/// Nobody should clean up a Worktree whose PR may still be open.
#[test]
fn a_done_issue_says_if_the_pr_is_unknown() {
    let (orbit, github) = (Orbit::start(), Github::start());
    orbit.has_issue_3();
    let sandbox = full_sandbox(&orbit, &github);
    sandbox.worktree("home/moira", "research");
    let run = sandbox.moira_in("home/moira.research", &["link", "MOIRA-3"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    let operation = Github::operation("PullRequests");
    github.server.reply(&operation, 500, "{}");
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(200, 40);
    block.select("Research");
    let screen = block.screen();
    let reason = "→ the Issue is done, but moira doesn't know yet if it has a PR";
    assert!(screen.has(reason), "{}", screen.text());
}

/// How the glyphs of a PR look in the Inbox and the Board, and in which group it is.
#[test]
fn a_pr_has_a_glyph_for_itself_its_checks_and_its_review() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let mut block = Block::inbox(&sandbox);
    let nothing = (' ', "");
    let open = (OPEN, "green");
    for (number, (changes, glyphs, reason)) in [
        (
            json!({"statusCheckRollup": null}),
            [open, nothing, nothing],
            "→ the PR waits for a review",
        ),
        (
            json!({"isDraft": true, "statusCheckRollup": checks("FAILURE")}),
            [(DRAFT, "dim"), (FAILED, "red"), nothing],
            "→ checks of the PR failed",
        ),
        (
            json!({"isDraft": true, "statusCheckRollup": checks("PENDING")}),
            [(DRAFT, "dim"), (RUNNING, "yellow"), nothing],
            "→ the PR is a draft",
        ),
        (
            json!({"statusCheckRollup": checks("PENDING")}),
            [open, (RUNNING, "yellow"), nothing],
            "→ the checks run",
        ),
        (
            json!({"statusCheckRollup": checks("SUCCESS"), "reviewDecision": "APPROVED"}),
            [open, (PASSED, "green"), (APPROVED, "green")],
            "→ the PR is approved: merge it",
        ),
        (
            json!({"statusCheckRollup": null, "reviewDecision": "CHANGES_REQUESTED"}),
            [open, nothing, (CHANGES, "yellow")],
            "→ the review asks for changes",
        ),
        // Somebody has to run them again.
        (
            json!({"statusCheckRollup": cancelled_checks(), "reviewDecision": "APPROVED"}),
            [open, (FAILED, "dim"), (APPROVED, "green")],
            "→ the PR is approved, but its checks were cancelled",
        ),
        // These have to be solved before anything else.
        (
            json!({"reviewDecision": "APPROVED", "mergeable": "CONFLICTING"}),
            [open, (RUNNING, "yellow"), (CONFLICT, "red")],
            "→ the PR has conflicts",
        ),
        // Of these the rest doesn't matter any more.
        (
            json!({"state": "MERGED", "reviewDecision": "APPROVED"}),
            [(MERGED, "magenta"), nothing, nothing],
            "→ the PR is merged: clean it up",
        ),
        (
            json!({"state": "CLOSED"}),
            [(CLOSED, "red"), nothing, nothing],
            "→ the PR was closed without merging: clean it up",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let title = format!("Login {number}");
        let mut pr = pr_with(&changes);
        pr["title"] = json!(title);
        has_prs(&github, page(&[pr], None), none());
        // The block shows it without being told.
        assert_eq!(refresh(&sandbox).code, Some(0));
        block.size(100, 30);
        let screen = block.until_it_has(&title);
        assert_eq!(screen.pr(&title), glyphs, "{changes}");
        block.select(&title);
        assert!(block.size(200, 30).has(reason), "{}", block.screen().text());
    }
}

#[test]
fn the_most_urgent_agent_of_a_worktree_shows() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let title = "Fix the login";
    let mut block = Block::inbox(&sandbox);
    let screen = block.size(90, 24);
    // Without an agent, the title starts at the edge.
    assert_eq!(screen.find(title).1, 2);
    let mut exited = agent("blocked");
    exited["owner"]["pid"] = json!(99);
    let idle = agent("idle");
    for (first, second, glyph, group) in [
        (
            agent("working"),
            agent("done"),
            Some((WAITS, "green")),
            "Needs you",
        ),
        (
            agent("error"),
            agent("done"),
            Some((WAITS, "red")),
            "Needs you",
        ),
        (
            agent("error"),
            agent("blocked"),
            Some((WAITS, "yellow")),
            "Needs you",
        ),
        // Rex still has what it said.
        (agent("working"), exited, None, "An agent is on it"),
        (idle.clone(), idle, None, "Waiting for others"),
    ] {
        block.rex_says(&tabs(&[("window:1", &[first]), ("window:2", &[second])]));
        // It looks at the agents every 2 seconds.
        let screen = block.wait(2.0);
        let (y, x) = screen.find(title);
        assert!(screen.lines()[..y].iter().any(|line| line.contains(group)));
        if let Some(glyph) = glyph {
            let (letter, style) = &screen.0[y][x - 2];
            assert_eq!((*letter, color(style)), glyph);
        } else if group == "An agent is on it" {
            let (letter, style) = &screen.0[y][x - 2];
            assert!(SPINNER.contains(letter));
            assert_eq!(color(style), "cyan");
            let next = block.wait(0.25);
            assert_ne!(next.0[y][x - 2].0, *letter);
        } else {
            assert_eq!(x, 2);
        }
    }
}

#[test]
fn enter_goes_to_the_tab_of_a_worktree() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let args = json!({"target": "login", "as_branch": true, "project": sandbox.path("home/moira")});
    sandbox.reply(&open_call(&args), r#"echo '{"branch":"login"}'"#);
    let mut block = Block::inbox(&sandbox);
    block.select("Fix the login");
    assert!(block.key("enter").has("Opening login…"));
    // The keys still work meanwhile.
    assert!(block.key("?").has("Agent"));
    block.key("?");
    block.until_it_has("Opened login");
    // The keys are back after a moment.
    assert!(block.wait(7.0).has("enter open"));
}

#[test]
fn enter_on_an_issue_asks_for_its_branch_and_selects_the_new_worktree() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    let call = open_call(&issue_9_args(&sandbox));
    // As the plugin does once the user answered.
    let open = format!(
        "cd '{}' && moira open MOIRA-9 --branch guide --no-start >/dev/null && echo '{}'",
        sandbox.path("home/moira"),
        json!({"branch": "guide", "warnings": ["no Rex app is connected"]}),
    );
    sandbox.reply(&call, &open);
    let mut block = Block::inbox(&sandbox);
    block.size(120, 30);
    block.select("Write the guide");
    block.key("enter");
    block.until_it_has("no Rex app is connected");
    let screen = block.until_it_has("branch    guide");
    assert_eq!(screen.groups(), ["In progress"]);
    // It stays until the next key.
    assert!(block.wait(60.0).has("no Rex app is connected"));
    assert!(!block.key("j").has("no Rex app is connected"));
}

#[test]
fn what_the_plugin_says_shows_in_the_block() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    let call = open_call(&issue_9_args(&sandbox));
    let mut block = Block::inbox(&sandbox);
    block.select("Write the guide");
    for (script, message) in [
        ("echo null", " Cancelled"),
        (
            "echo \"Error: moira: can't ask: no Rex app is connected\" >&2; exit 1",
            " can't ask: no Rex app is connected",
        ),
        (
            "echo 'Error: Remote Control is off' >&2; exit 1",
            " Remote Control is off",
        ),
    ] {
        sandbox.reply(&call, script);
        block.key("enter");
        block.until(|screen| screen.lines().iter().any(|line| line == message));
    }
}

#[test]
fn s_starts_the_issue() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.worktree("home/moira", "spare");
    let mut block = Block::inbox(&sandbox);
    block.select("Write the guide");
    block.key("s");
    block.until_it_has("Moved MOIRA-9 to In Progress");
    assert_eq!(orbit.take_changes().len(), 1);

    block.select("spare");
    assert!(block.key("s").has("no Issue is linked to spare"));

    orbit.fails(&Orbit::issue("MOIRA-6"), 404, "not_found");
    block.select("Domain model");
    block.key("s");
    let screen = block.until(|screen| !screen.has("Starting"));
    assert!(screen.has("can't Start MOIRA-6: "));
}

#[test]
fn a_guessed_issue_is_not_started() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.select("Write the guide");
    assert!(block.key("s").has("MOIRA-9 is only a guess"));
    assert!(orbit.take_changes().is_empty());
}

#[test]
fn o_opens_the_pr_and_shift_o_the_issue() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let pr = "xdg-open https://github.com/acme/shop/pull/51";
    sandbox.reply(pr, "true");
    let issue = Orbit::issue_9("Todo", &[USER_ID])["url"].clone();
    let issue = format!("xdg-open {}", issue.as_str().unwrap());
    sandbox.reply(&issue, "echo 'no browser' >&2; exit 3");
    let mut block = Block::inbox(&sandbox);
    block.size(120, 30);
    block.select("Fix the login");
    block.key("o");
    assert!(block.key("O").has("there is no Issue to open here"));
    block.select("Write the guide");
    assert!(block.key("o").has("there is no PR to open here"));
    block.key("O");
    block.until_it_has("xdg-open failed: no browser");
    let calls = sandbox.calls();
    let opened: Vec<_> = calls
        .iter()
        .filter(|call| call.starts_with("xdg-open"))
        .collect();
    assert_eq!(opened, [pr, &issue]);
}

/// The title of the selected row or card, which has the bar.
fn selected(screen: &Screen) -> String {
    let lines = screen.lines();
    let line = lines.iter().find_map(|line| line.strip_prefix('▌'));
    let line = line.expect("something is selected").trim_start();
    line.split("  ").next().unwrap().to_owned()
}

#[test]
fn the_keys_move_the_selection() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let mut block = Block::inbox(&sandbox);
    // The groups are others, progress, ready and finished.
    let screen = block.size(90, 24);
    assert_eq!(
        screen.groups(),
        [
            "In progress",
            "Waiting for others",
            "Ready to start",
            "Finished"
        ]
    );
    for (key, title) in [
        ("G", "Rotate the keys"),
        ("j", "Rotate the keys"),
        ("k", "Write the guide"),
        ("up", "Fix the login"),
        ("[", "unpushed"),
        ("]", "Fix the login"),
        ("g", "unpushed"),
        ("k", "unpushed"),
        ("down", "Domain model"),
        ("j", "Fix the login"),
        // There are no columns here.
        ("l", "Fix the login"),
    ] {
        assert_eq!(selected(&block.key(key)), title, "after {key}");
    }
    // The row has a background and a blue bar over both lines.
    let screen = block.screen();
    let (y, _) = screen.find("Fix the login");
    for row in &screen.0[y..y + 2] {
        assert_eq!((row[0].0, color(&row[0].1)), ('▌', "blue"));
        assert!(row.iter().all(|(_, style)| style["bg"].is_object()));
    }
    let wheel = json!({"mouse": {"kind": "wheel", "dy": 1, "x": 1, "y": 1}});
    assert_eq!(selected(&block.send(&wheel)), "Write the guide");
}

#[test]
fn a_long_list_scrolls_with_the_selection() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let mut block = Block::inbox(&sandbox);
    block.size(90, 8);
    let screen = block.key("G");
    assert!(screen.has("Rotate the keys") && !screen.has("unpushed"));
    let screen = block.key("g");
    assert!(screen.has("In progress") && screen.has("unpushed"));
}

#[test]
fn a_second_click_opens() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.reply(&open_call(&issue_9_args(&sandbox)), "echo null");
    let mut block = Block::inbox(&sandbox);
    block.click("Domain model");
    assert!(sandbox.rex_calls().is_empty());
    // A key selects it, so the next click is the first one.
    block.key("k");
    block.click("Write the guide");
    assert!(!block.screen().has("Opening"));
    // Also on the other line of the row.
    block.click("MOIRA-9");
    block.until_it_has("Cancelled");
}

#[test]
fn the_filter_finds_words_anywhere() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let mut block = Block::inbox(&sandbox);
    block.size(90, 24);
    block.key("/");
    let screen = block.keys("login FIX");
    assert_eq!(screen.groups(), ["Waiting for others"]);
    assert_eq!(selected(&screen), "Fix the login");
    // It stays after enter, and then the keys move again.
    block.key("enter");
    assert!(block.key("j").has(" / login FIX"));
    assert_eq!(block.key("esc").groups().len(), 4);

    block.key("/");
    assert_eq!(block.keys("moira-9").groups(), ["Ready to start"]);
    block.key("esc");
    let screen = block.send(&json!({"paste": "nothing\nlike it"}));
    assert!(screen.has(" / nothing like it"));
    assert!(screen.has("Nothing matches"));
}

#[test]
fn an_issue_that_projects_share_is_there_once() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    share_the_scope(&sandbox);
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    let screen = block.size(90, 24);
    assert_eq!(screen.text().matches("Write the guide").count(), 1);
    assert!(screen.has("MOIRA-9 · 2 Projects"));
    // The filter looks for the names of the Projects, not for that text.
    block.key("/");
    assert!(block.keys("projects").has("Nothing matches"));
    block.key("esc");
    block.key("/");
    assert!(block.keys("other").has("Write the guide"));
    block.key("esc");

    let projects = ["home/moira", "home/other"].map(|folder| sandbox.path(folder));
    let args = json!({
        "target": "MOIRA-9",
        "project": projects[0],
        "projects": projects,
        "ask_branch": true,
    });
    sandbox.reply(&open_call(&args), "echo null");
    block.select("Write the guide");
    block.key("enter");
    block.until_it_has("Cancelled");

    // With a Worktree in one of them, the other doesn't list it either.
    sandbox.worktree("home/other", "guide");
    let run = sandbox.moira_in("home/other.guide", &["link", "MOIRA-9"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    let screen = block.until_it_has("MOIRA-9 · other");
    assert_eq!(screen.text().matches("MOIRA-9").count(), 1);
}

/// Both have a #42, and it isn't the same one.
#[test]
fn a_worktree_hides_no_issue_of_another_repository() {
    let github = Github::start();
    let sandbox = github::sandbox(&github);
    github::add_project_without_scope(&sandbox, "other");
    let origin = "git@127.0.0.1:acme/other.git";
    sandbox.run_in("home/other", "git", &["remote", "add", "origin", origin]);
    sandbox.worktree("home/moira", "42-login");
    let refresh = |project: &str| {
        let run = sandbox.moira(&["refresh", "--project", project]);
        assert_eq!(run.code, Some(0), "{run:?}");
    };
    refresh("moira");
    let mut others = Github::fixture("mine");
    let issue = &mut others["data"]["repository"]["issues"]["nodes"][0];
    issue["title"] = json!("Another one");
    issue["url"] = json!("https://github.com/acme/other/issues/42");
    github.answers("Issues", &others);
    refresh("other");

    let mut block = Block::inbox(&sandbox);
    let screen = block.size(90, 40);

    assert!(screen.has("Fix the login"), "{}", screen.text());
    assert!(screen.has("Another one"), "{}", screen.text());
}

#[test]
fn a_goes_through_the_accounts() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.repo("home/dotfiles");
    sandbox.moira_in("home/dotfiles", &["list"]);
    sandbox.worktree("home/dotfiles", "fonts");
    let mut block = Block::inbox(&sandbox);
    assert!(block.screen().has("fonts"));
    let screen = block.key("a");
    assert!(!screen.has("fonts") && screen.has("Write the guide"));
    assert!(screen.lines()[0].contains("lab · "));
    assert!(block.key("a").has("fonts"));
}

/// MOIRA-9 is in the current cycle, and MOIRA-21 and MOIRA-22 are in another. The last
/// has a Worktree.
#[test]
fn shift_c_leaves_out_other_cycles() {
    let orbit = Orbit::start();
    let issues = [("9", "now"), ("21", "past"), ("22", "past")].map(|(number, cycle)| {
        let mut issue = Orbit::issue_9("Todo", &[USER_ID]);
        issue["identifier"] = json!(format!("MOIRA-{number}"));
        issue["url"] = json!(format!("https://orbit.example.com/{number}"));
        issue["cycle_id"] = json!(cycle);
        issue
    });
    let reply = json!({"items": issues, "next_cursor": null});
    orbit.server.reply(&Orbit::mine(), 200, &reply.to_string());
    let cycle = |id: &str, start: &str, end: &str| json!({"id": id, "number": 1, "starts_at": start, "ends_at": end});
    let reply = json!({"items": [
        cycle("past", "2020-01-01T00:00:00Z", "2020-01-15T00:00:00.000Z"),
        cycle("now", "2020-01-15T00:00:00.000Z", "2999-01-01T00:00:00Z"),
    ]});
    orbit
        .server
        .reply(&Orbit::cycles(), 200, &reply.to_string());
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-22-guide");
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    assert!(block.screen().has("MOIRA-21"));
    let screen = block.key("C");
    assert!(screen.lines()[0].contains("this cycle"));
    assert!(!screen.has("MOIRA-21") && screen.has("MOIRA-22") && screen.has("MOIRA-9"));
    assert!(block.key("C").has("MOIRA-21"));

    // The config says how it starts.
    let config = sandbox.read_config();
    sandbox.config(&format!("{config}[dashboard]\ncurrent_cycle = true\n"));
    let mut block = Block::inbox(&sandbox);
    assert!(!block.screen().has("MOIRA-21"));
    assert!(block.key("C").has("MOIRA-21"));
}

#[test]
fn an_issue_without_a_worktree_goes_by_its_state() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(120, 24);
    block.select("Domain model");
    let screen = block.screen();
    assert_eq!(screen.groups(), ["In progress", "Ready to start"]);
    assert!(screen.has("→ started, but it has no Worktree here"));

    sandbox.configure_start("waiting_states = [\"in progress\"]", "");
    let mut block = Block::inbox(&sandbox);
    block.size(120, 24);
    block.select("Domain model");
    let screen = block.screen();
    assert_eq!(screen.groups(), ["Waiting for others", "Ready to start"]);
    assert!(screen.has("→ the Issue waits: In Progress"));
    let mut block = Block::open(&sandbox, &json!({"view": "board"}), &no_sessions());
    assert_eq!(
        columns(&block.size(200, 24)),
        "● To start 1 ● Building 0 ● In review 1 ● To merge 0 ● Finished 0"
    );
}

/// The titles in the top line of the Board.
fn columns(screen: &Screen) -> String {
    let line = &screen.lines()[1];
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_board_shows_how_far_the_work_is() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let mut block = Block::open(&sandbox, &json!({"view": "board"}), &no_sessions());
    let screen = block.size(200, 24);
    assert_eq!(
        columns(&screen),
        "● To start 1 ● Building 2 ● In review 1 ● To merge 0 ● Finished 1"
    );
    insta::assert_snapshot!(screen.text());

    // As many as fit, always with the selected one.
    let screen = block.size(90, 24);
    assert_eq!(
        columns(&screen),
        "● To start 1 ● Building 2 ● In review 1 ›"
    );
    assert_eq!(selected(&screen), "Write the guide");
}

#[test]
fn the_keys_go_through_the_columns_of_the_board() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let mut block = Block::open(&sandbox, &json!({"view": "board"}), &no_sessions());
    block.size(35, 24);
    let mut after = |key: &str| {
        let screen = block.key(key);
        let title = selected(&screen);
        (title, columns(&screen))
    };
    let at = |title: &str, column: &str| (title.to_owned(), column.to_owned());
    assert_eq!(after("l"), at("unpushed", "‹ Building 2 ›"));
    assert_eq!(after("j"), at("Domain model", "‹ Building 2 ›"));
    // It stays in the column.
    assert_eq!(after("j"), at("Domain model", "‹ Building 2 ›"));
    assert_eq!(after("l"), at("Fix the login", "‹ In review 1 ›"));
    // Nothing is in To merge.
    assert_eq!(after("l"), at("Rotate the keys", "‹ Finished 1"));
    assert_eq!(after("l"), at("Rotate the keys", "‹ Finished 1"));
    assert_eq!(after("h").0, "Fix the login");
}

#[test]
fn a_card_has_two_lines_for_its_title() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let title = "Let the customers of the shop log in with a passkey instead of a password";
    let pr = pr_with(&json!({"title": title, "reviewDecision": "APPROVED"}));
    has_prs(&github, page(&[pr], None), none());
    let sandbox = full_sandbox(&orbit, &github);
    let replies = tabs(&[("window:1", &[agent("done")])]);
    let mut block = Block::open(&sandbox, &json!({"view": "board"}), &replies);
    block.size(150, 24);
    block.key("l");
    let screen = block.key("l");
    let (y, x) = screen.find("Let the customers");
    assert_eq!(screen.0[y][x - 2].0, WAITS);
    let column = |row: usize| -> String {
        let row = &screen.0[row][x..x + 26];
        row.iter()
            .map(|cell| cell.0)
            .collect::<String>()
            .trim_end()
            .to_owned()
    };
    assert_eq!(column(y), "Let the customers of the");
    assert_eq!(column(y + 1), "shop log in with a passk…");
    assert!(column(y + 2).starts_with("moira "));
    assert!(column(y + 2).contains(OPEN));
}

#[test]
fn the_rail_has_the_worktrees_with_a_tab_and_those_that_need_me() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let login = pr_with(&json!({"title": "[Shop] Fix the login"}));
    let keys = pr_with(&json!({"title": "Rotate the keys", "mergeable": "CONFLICTING"}));
    has_prs(&github, page(&[login], None), page(&[keys], None));
    let sandbox = full_sandbox(&orbit, &github);
    let mut replies = tabs(&[("window:1", &[agent("working")])]);
    // The Rail is a split in the first tab.
    let blocks = &mut replies["session.view session:a"]["ok"]["windows"][0]["layers"][0]["blocks"];
    let this = json!({"block_id": "block:dashboard", "creator_name": "dev.moira"});
    blocks.as_array_mut().unwrap().push(this);
    let mut block = Block::open(&sandbox, &json!({"view": "rail"}), &replies);
    let screen = block.size(40, 12);
    let lines = screen.lines();
    assert_eq!(lines[1], " moira");
    let (y, x) = screen.find("Fix the login");
    assert_eq!((y, x), (2, 3));
    assert!(SPINNER.contains(&screen.0[y][1].0));
    // The checks of the first, and the conflicts of the other.
    assert_eq!(
        (screen.0[2][38].0, color(&screen.0[2][38].1)),
        (RUNNING, "yellow")
    );
    assert_eq!(
        (screen.0[3][38].0, color(&screen.0[3][38].1)),
        (CONFLICT, "red")
    );
    assert_eq!((screen.0[2][0].0, color(&screen.0[2][0].1)), ('▌', "cyan"));
    assert_eq!(screen.0[3][0].0, ' ');
    assert!(!screen.has("[Shop]") && !screen.has("unpushed") && !screen.has("Write the guide"));
    assert!(screen.has("1 more Worktree"));
}

#[test]
fn tab_goes_through_the_views() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    // The Cleanup view asks what is in them.
    sandbox.rex_panes(&["window:1", "window:2"], &[]);
    let mut block = Block::inbox(&sandbox);
    block.size(160, 24);
    block.select("Fix the login");
    let screen = block.key("tab");
    assert!(columns(&screen).starts_with("● To start 1"));
    // The selection stays.
    assert!(screen.has("▌  Fix the login"));
    assert!(block.key("tab").has("3 more Worktrees"));
    block.key("tab");
    block.until_it_has(" ● Safe to remove, but not finished");
    assert_eq!(block.key("tab").groups().len(), 4);
    block.key("shift+tab");
    assert!(block.key("shift+tab").has("3 more Worktrees"));
}

#[test]
fn the_question_mark_explains_every_glyph() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let mut block = Block::inbox(&sandbox);
    block.size(90, 24);
    let screen = block.key("?");
    insta::assert_snapshot!(screen.text());
    for glyph in [
        WAITS, SPINNER[0], OPEN, DRAFT, MERGED, CLOSED, PASSED, FAILED, RUNNING, APPROVED, CHANGES,
        CONFLICT,
    ] {
        assert!(screen.has(&glyph.to_string()), "{glyph:?}");
    }
    assert!(!block.key("?").has("Pull request"));
    // Another key only closes it too.
    block.key("?");
    let screen = block.key("tab");
    assert!(!screen.has("Pull request") && screen.has("tab view"));
    // It fits in the Rail too.
    block.size(40, 40);
    let screen = block.key("?");
    assert!(screen.has("solve them first") && screen.has("fetch everything again"));
}

#[test]
fn r_fetches_everything_again() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let mut block = Block::inbox(&sandbox);
    let screen = block.size(90, 24);
    assert!(screen.lines()[0].contains("never fetched"));
    assert!(block.key("r").has("Fetching everything again…"));
    let screen = block.until_it_has("Write the guide");
    assert!(screen.lines()[0].contains("just now"));

    // One that fails is named, and what is known stays.
    orbit.fails(Orbit::ME, 401, "unauthorized");
    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    block.key("r");
    let screen = block.until_it_has("⚠ lab fails");
    assert!(screen.has("Write the guide"));
    assert!(screen.has(" ⚠ lab: "));
    assert_eq!(color(screen.style("⚠ lab: ")), "red");
}

#[test]
fn what_was_known_shows_at_once_and_is_updated_in_the_background() {
    let orbit = Orbit::start();
    let mut sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "login");
    refresh(&sandbox);
    let go = sandbox.path("go");
    sandbox.stub_wt_list(&format!("until [ -e '{go}' ]; do sleep 0.01; done; exit 1"));

    let mut block = Block::start(&sandbox, &json!({}), &no_sessions());
    let screen = block.wait(0.0);
    assert!(
        screen.has("login") && screen.has("Write the guide"),
        "{}",
        screen.text()
    );
    assert!(screen.is_updating());
    assert!(screen.lines()[0].ends_with("just now"));
    // The keys work already.
    assert!(block.key("tab").has("To start"));

    fs::write(sandbox.dir("go"), "").unwrap();
    let screen = block.until(|screen| !screen.is_updating());
    // `wt` fails, which only the listing in the background knows.
    assert!(screen.has("⚠ moira: "), "{}", screen.text());
}

#[test]
fn what_is_old_is_fetched_and_shows_once_it_came() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.refresh_every("60s");
    sandbox.time_passes(Duration::from_secs(60));
    let mut issue = Orbit::issue_9("Todo", &[USER_ID]);
    issue["title"] = json!("Write the manual");
    let reply = json!({"items": [issue], "next_cursor": null});
    orbit.server.reply(&Orbit::mine(), 200, &reply.to_string());

    let mut block = Block::start(&sandbox, &json!({}), &no_sessions());
    let screen = block.wait(0.0);
    assert!(screen.has("Write the guide") && screen.is_updating());
    // Without waiting for the next look at everything.
    let screen = block.until(|screen| !screen.is_updating());
    assert!(screen.has("Write the manual"), "{}", screen.text());
    assert!(screen.lines()[0].ends_with("just now"));
}

/// Another process asks the source, so this one can't, and doesn't try again and again.
#[test]
fn a_source_that_stays_old_does_not_keep_it_busy() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.refresh_every("60s");
    sandbox.time_passes(Duration::from_secs(60));
    let lock = File::open(&sandbox.source_files(".refresh.lock")[0]).unwrap();
    lock.lock().unwrap();
    orbit.server.take_requests();

    let mut block = Block::inbox(&sandbox);
    assert!(block.screen().lines()[0].ends_with("1m ago"));
    assert!(!block.wait(1.0).is_updating());
    assert!(orbit.server.take_requests().is_empty());
}

/// What another key said meanwhile stays.
#[test]
fn a_refresh_that_ends_takes_only_its_own_message_away() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.worktree("home/moira", "spare");
    let mut block = Block::inbox(&sandbox);
    block.size(90, 24);
    block.select("spare");
    orbit.server.take_requests();
    block.key("r");
    let problem = "no Issue is linked to spare";
    assert!(block.key("s").has(problem));
    // Long enough for the refresh to end.
    for _ in 0..40 {
        block.wait(0.25);
        thread::sleep(Duration::from_millis(50));
    }
    assert!(!orbit.server.take_requests().is_empty());
    assert!(block.screen().has(problem));
}

/// Nothing may wait for it for good.
#[test]
fn an_answer_that_never_comes_is_given_up() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    let call = open_call(&issue_9_args(&sandbox));
    let started = sandbox.path("started");
    // It runs for longer than the test waits, and the time of the block passes at once.
    sandbox.reply(&call, &format!("touch '{started}'; sleep 5"));
    let mut block = Block::inbox(&sandbox);
    block.select("Write the guide");
    assert!(block.key("enter").has("Opening MOIRA-9…"));
    assert!(block.wait(600.0).has("Opening MOIRA-9…"));
    assert!(
        block
            .wait(70.0)
            .has("a program in the background left no answer")
    );
    // It can open again.
    sandbox.reply(&call, "echo null");
    block.key("enter");
    block.until_it_has("Cancelled");
}

#[test]
fn an_error_of_moira_list_shows_and_goes_away() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    let config = sandbox.read_config();
    sandbox.config("nonsense = 1\n");
    let mut block = Block::inbox(&sandbox);
    assert!(block.size(90, 24).has("nonsense"));
    // The keys that need something to show do nothing.
    block.keys("jksoOaCgG[]");
    block.key("enter");
    sandbox.config(&config);
    block.until_it_has("Write the guide");

    // What it knows already stays.
    sandbox.config("nonsense = 1\n");
    let screen = block.until_it_has("⚠ moira fails");
    assert!(screen.has("nonsense") && screen.has("Write the guide"));
}

/// What it knew of the agents stays until Rex says something else.
#[test]
fn a_session_that_rex_cannot_show_is_said() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let sandbox = full_sandbox(&orbit, &github);
    let replies = tabs(&[("window:1", &[agent("blocked")])]);
    let mut block = Block::open(&sandbox, &json!({}), &replies);
    block.rex_says(&json!({"session.view session:a": {"err": "it is too busy"}}));
    let screen = block.wait(2.0);
    assert!(screen.has("⚠ Rex: it is too busy"));
    assert_eq!(screen.groups()[0], "Needs you");

    // It closed.
    block.rex_says(&no_sessions());
    let screen = block.wait(2.0);
    assert!(!screen.has("⚠ Rex"));
    assert_ne!(screen.groups()[0], "Needs you");
}

#[test]
fn an_approved_pr_needs_me_while_an_agent_works() {
    let (orbit, github) = (Orbit::start(), Github::start());
    let approved = pr_with(&json!({
        "statusCheckRollup": checks("SUCCESS"),
        "reviewDecision": "APPROVED",
    }));
    has_prs(&github, page(&[approved], None), none());
    let sandbox = full_sandbox(&orbit, &github);
    let replies = tabs(&[("window:1", &[agent("working")])]);
    let mut block = Block::open(&sandbox, &json!({}), &replies);
    let screen = block.size(200, 24);
    assert_eq!(screen.groups()[0], "Needs you");
    assert!(screen.has("→ the PR is approved: merge it"));
}

#[test]
fn a_rex_that_does_not_answer_is_said() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let replies = json!({"session.list": {"err": "it is too busy"}});
    let mut block = Block::open(&sandbox, &json!({}), &replies);
    assert!(block.screen().has("⚠ Rex: it is too busy"));
}

#[test]
fn q_closes_the_block() {
    let sandbox = Sandbox::new();
    let mut block = Block::inbox(&sandbox);
    assert!(block.screen().has("No Worktree and no Issue yet"));
    let answer = block.answer(&json!({"key": "q", "text": "q"}));
    assert_eq!(answer, json!({"closed": true}));
}

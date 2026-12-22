//! `moira link --guess`: finding the Issues of Worktrees that have no stored link.

use std::fs::File;
use std::io::{Read, Write};
use std::process::{Child, Stdio};

use rustix::pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, unlockpt};
use serde_json::{Value, json};

use crate::forge::{forge_config, set_origin};
use crate::http::{Github, Linear, Orbit};
use crate::sandbox::{Run, Sandbox, sandbox as orbit_sandbox};

const GUESS: [&str; 3] = ["link", "--guess", "--json"];

/// The Issues of Linear by their keys. Any other key is none.
const ISSUES: [(&str, &str); 4] = [
    ("ENG-1", "First"),
    ("ENG-2", "Second"),
    ("ENG-3", "Third"),
    ("OPS-7", "Rotate the keys"),
];

/// A sandbox with the repo `home/moira`, whose Issues are in the teams `ENG` and `OPS`
/// of this Linear and whose PRs are in `acme/shop` of this GitHub. It has a Worktree for
/// each of the branches, which are in the order of `wt list` if they are in that of the
/// alphabet.
pub fn sandbox(linear: &Linear, github: &Github, branches: &[&str]) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_linear_at("home/moira", &linear.server.url);
    let config = sandbox.read_config();
    add_forge(&sandbox, github, &config);
    for branch in branches {
        sandbox.worktree("home/moira", branch);
    }
    linear_has_issues(linear);
    ties(linear, None);
    prs(github, &[]);
    sandbox
}

/// Adds this GitHub to the config, with the PRs of `home/moira` in `acme/shop`.
fn add_forge(sandbox: &Sandbox, github: &Github, config: &str) {
    let forge = forge_config(sandbox, &github.server.url);
    sandbox.config(&format!("{config}{forge}"));
    set_origin(sandbox, "git@127.0.0.1:acme/shop.git");
}

fn linear_issue(key: &str, title: &str) -> Value {
    let mut issue = Linear::fixture("by_key")["data"]["issues"]["nodes"][0].clone();
    issue["identifier"] = json!(key);
    issue["title"] = json!(title);
    issue
}

/// Linear knows `ISSUES`, whichever keys it is asked for.
fn linear_has_issues(linear: &Linear) {
    let issues = ISSUES.map(|(key, title)| linear_issue(key, title));
    let reply = json!({"data": {"issues": {"nodes": issues}}}).to_string();
    let operation = Linear::operation("IssuesByKey");
    linear.server.reply(&operation, 200, &reply);
}

/// Linear ties every branch it is asked about to this Issue.
fn ties(linear: &Linear, issue: Option<(&str, &str)>) {
    let issue = issue.map(|(key, title)| linear_issue(key, title));
    let reply = json!({"data": {"issueVcsBranchSearch": issue}}).to_string();
    let operation = Linear::operation("IssueByBranch");
    linear.server.reply(&operation, 200, &reply);
}

/// The branches moira asks GitHub about have PRs with these titles and bodies, numbered
/// from 1. No title is no PR, and neither is a branch after the last.
pub fn prs(github: &Github, prs: &[(&str, &str)]) {
    let recorded = Github::fixture("pull_requests");
    let recorded = &recorded["data"]["repository"]["open0"]["nodes"][0];
    let none = json!({"nodes": [], "pageInfo": {"hasNextPage": false, "endCursor": null}});
    let mut repository = json!({"owner": {"login": "acme"}});
    let mut bodies = json!({});
    for at in 0..5 {
        let mut open = none.clone();
        if let Some((title, body)) = prs.get(at).filter(|(title, _)| !title.is_empty()) {
            let number = at + 1;
            let mut pr = recorded.clone();
            pr["number"] = json!(number);
            pr["title"] = json!(title);
            open["nodes"] = json!([pr]);
            bodies[format!("pr{number}")] = json!({"number": number, "body": body});
        }
        repository[format!("open{at}")] = open;
        repository[format!("ended{at}")] = none.clone();
    }
    github.answers("PullRequests", &json!({"data": {"repository": repository}}));
    github.answers("Bodies", &json!({"data": {"repository": bodies}}));
}

fn guess(sandbox: &Sandbox) -> Value {
    let run = sandbox.moira_in("home/moira", &GUESS);
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0), "{run:?}");
    run.json()
}

fn found(branch: &str, key: &str, title: &str, origin: &Value) -> Value {
    json!({"branch": branch, "key": key, "title": title, "origin": origin})
}

fn no_match(branch: &str) -> Value {
    json!({"branch": branch, "several": []})
}

#[test]
fn the_name_the_tracker_and_the_pr_are_tried_in_this_order() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["a", "b", "c", "eng-1-x", "ops-7"]);
    sandbox.moira_in("home/moira", &["link", "ENG-9", "--branch", "ops-7"]);
    // Only the first question, which can be about any of the branches, gets an Issue.
    let tied = json!({"data": {"issueVcsBranchSearch": linear_issue("ENG-2", "Second")}});
    let operation = Linear::operation("IssueByBranch");
    linear
        .server
        .reply_once(&operation, 200, "", &tied.to_string());
    prs(
        &github,
        &[("Rotate OPS-7", "Closes ENG-3"), ("Third", "See eng-3.")],
    );

    let json = guess(&sandbox);

    let matches = json["matches"].as_array().unwrap();
    let mut origins: Vec<&Value> = matches.iter().map(|found| &found["origin"]).collect();
    let name = origins.pop().unwrap();
    assert_eq!(*name, json!({"from": "branch_name"}));
    assert_eq!(
        matches[3],
        found("eng-1-x", "ENG-1", "First", &json!({"from": "branch_name"}))
    );
    let of = |key: &str| {
        let mut matches = matches.iter();
        matches.find(|found| found["key"] == key).unwrap()
    };
    assert_eq!(of("ENG-2")["origin"], json!({"from": "tracker"}));
    assert_eq!(of("OPS-7")["origin"], json!({"from": "pr_title", "pr": 1}));
    assert_eq!(of("ENG-3")["origin"], json!({"from": "pr_body", "pr": 2}));
    assert_eq!(json["unmatched"], json!([]));
    assert_eq!(json["errors"], json!([]));

    // What had a match wasn't looked up again, and neither was the stored link.
    let mut asked: Vec<Value> = linear.take_variables("IssueByBranch");
    asked.sort_by_key(ToString::to_string);
    let branches = ["a", "b", "c"].map(|branch| json!({ "branch": branch }));
    assert_eq!(asked, branches);
    let variables = &github.take_variables("PullRequests")[0];
    assert_eq!(variables["open2"], Value::Null);
    // Nobody confirmed anything.
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"ops-7": {"issue": "ENG-9"}}})
    );
}

#[test]
fn without_worktrees_to_link_nothing_is_asked() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-1"]);
    sandbox.moira_in("home/moira", &["link", "ENG-2", "--branch", "eng-1"]);

    let run = sandbox.moira_in("home/moira", &["link", "--guess"]);

    assert_eq!(run.stdout, "No Worktree is without a stored Issue Link\n");
    assert_eq!(run.code, Some(0));
    assert_eq!(linear.server.take_paths(), [""; 0]);
    assert_eq!(github.server.take_paths(), [""; 0]);
}

#[test]
fn only_keys_in_the_scope_count() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["other-1", "plain"]);
    ties(&linear, Some(("WEB-4", "Of another team")));
    prs(&github, &[("WEB-4: title", "Closes WEB-4"), ("UTF-8", "")]);

    let json = guess(&sandbox);

    assert_eq!(json["matches"], json!([]));
    assert_eq!(json["not_found"], json!([]));
    let unmatched = json!([no_match("other-1"), no_match("plain")]);
    assert_eq!(json["unmatched"], unmatched);
}

#[test]
fn a_key_the_tracker_does_not_have_is_no_match() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-404-page", "eng-500"]);
    prs(&github, &[("The page of ENG-1", ""), ("ENG-501", "")]);

    let json = guess(&sandbox);

    let origin = json!({"from": "pr_title", "pr": 1});
    // The next lookup still can find one.
    let matches = json!([found("eng-404-page", "ENG-1", "First", &origin)]);
    assert_eq!(json["matches"], matches);
    assert_eq!(json["unmatched"], json!([no_match("eng-500")]));
    let missing = json["not_found"].as_array().unwrap();
    let keys: Vec<&Value> = missing.iter().map(|missing| &missing["key"]).collect();
    assert_eq!(keys, ["ENG-404", "ENG-500", "ENG-501"]);
    let message = "Linear has no Issue ENG-404, or the token has no access to it";
    assert_eq!(missing[0]["error"]["message"], message);
}

#[test]
fn of_several_keys_in_a_pr_the_closed_one_wins() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["a", "b", "c", "d"]);
    prs(
        &github,
        &[
            ("Login", "After ENG-1 and ENG-2.\n\nFixes ENG-3"),
            ("ENG-1 and ENG-2", "Closes ENG-2"),
            ("Login", "Closes ENG-1, ENG-2. See ENG-3"),
            // The comment is of the template.
            (
                "Login",
                "<!-- Closes ENG-1 -->\nPart of ENG-2, not of ENG-404",
            ),
        ],
    );

    let json = guess(&sandbox);

    let origin = |from: &str, pr: u32| json!({"from": from, "pr": pr});
    let matches = json!([
        found("a", "ENG-3", "Third", &origin("pr_body", 1)),
        found("b", "ENG-2", "Second", &origin("pr_title", 2)),
        found("d", "ENG-2", "Second", &origin("pr_body", 4)),
    ]);
    assert_eq!(json["matches"], matches);
    let several = json!([
        {"key": "ENG-1", "title": "First"},
        {"key": "ENG-2", "title": "Second"},
    ]);
    let unmatched = json!([{"branch": "c", "several": several}]);
    assert_eq!(json["unmatched"], unmatched);
}

#[test]
fn without_the_tracker_the_name_and_the_pr_still_count() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["a", "eng-1"]);
    prs(&github, &[("ENG-2", "")]);
    let rejected = Linear::fixture("unauthorized").to_string();
    let operation = Linear::operation("IssuesByKey");
    linear.server.reply(&operation, 401, &rejected);

    let run = sandbox.moira_in("home/moira", &GUESS);

    assert_eq!(run.code, Some(1));
    let json = run.json();
    let matches = json!([
        found("a", "ENG-2", "", &json!({"from": "pr_title", "pr": 1})),
        found("eng-1", "ENG-1", "", &json!({"from": "branch_name"})),
    ]);
    let mut expected = matches;
    for found in expected.as_array_mut().unwrap() {
        found["title"] = Value::Null;
    }
    assert_eq!(json["matches"], expected);
    assert_eq!(json["errors"].as_array().unwrap().len(), 1);
    assert_eq!(json["errors"][0]["kind"], "auth");
    // One failure is enough to stop asking.
    assert_eq!(linear.server.take_requests().len(), 1);
}

#[test]
fn one_failed_lookup_by_branch_does_not_stop_the_others() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["a", "b"]);
    prs(&github, &[("ENG-1", ""), ("ENG-404", "")]);
    let operation = Linear::operation("IssueByBranch");
    linear.server.reply_once(&operation, 502, "", "{}");

    let run = sandbox.moira_in("home/moira", &GUESS);

    assert_eq!(run.code, Some(1));
    let json = run.json();
    let origin = json!({"from": "pr_title", "pr": 1});
    let matches = json!([found("a", "ENG-1", "First", &origin)]);
    assert_eq!(json["matches"], matches);
    assert_eq!(json["not_found"][0]["key"], "ENG-404");
    assert_eq!(json["errors"].as_array().unwrap().len(), 1);
}

#[test]
fn a_worktree_in_the_middle_of_a_rebase_is_not_left_out() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-1"]);
    sandbox.commit("home/moira.eng-1", "Second");
    let args = [
        "rebase",
        "--quiet",
        "--force-rebase",
        "--exec=false",
        "HEAD~1",
    ];
    let output = sandbox
        .command("git")
        .current_dir(sandbox.dir("home/moira.eng-1"))
        .args(args)
        .output()
        .unwrap();
    assert!(!output.status.success(), "the rebase stops at `false`");

    let json = guess(&sandbox);

    let origin = json!({"from": "branch_name"});
    let matches = json!([found("eng-1", "ENG-1", "First", &origin)]);
    assert_eq!(json["matches"], matches);
}

#[test]
fn without_the_forge_the_other_lookups_still_run() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-1", "plain"]);
    let operation = Github::operation("PullRequests");
    github.server.reply(&operation, 502, "{}");

    let run = sandbox.moira_in("home/moira", &["link", "--guess"]);

    assert_eq!(
        run.stdout,
        "\
eng-1  ENG-1  First  (from the branch's name)
plain  no Issue found
  to link it: moira link KEY --branch plain
"
    );
    assert!(
        run.stderr.starts_with("error: GitHub answered 502"),
        "{run:?}"
    );
    assert!(run.stderr.contains("run it in a terminal"), "{run:?}");
    assert_eq!(run.code, Some(1));
}

/// A bare number is of the repository the PR is in.
#[test]
fn a_github_key_has_to_be_of_the_repository_of_the_issues() {
    let url = "Closes https://127.0.0.1/acme/shop/issues/42";
    for (scope, body, matched) in [
        ("acme/shop", "Closes #42", true),
        ("Acme/Shop", url, true),
        ("acme/other", "Closes #42", false),
        ("acme/other", url, false),
        ("acme/other", "Closes acme/other#42", true),
    ] {
        let github = Github::start();
        let sandbox = Sandbox::new();
        sandbox.repo("home/moira");
        sandbox.bind_to_github_at("home/moira", &github.server.url);
        let config = sandbox.read_config().replace("acme/shop", scope);
        add_forge(&sandbox, &github, &config);
        sandbox.worktree("home/moira", "login");
        prs(&github, &[("Login", body)]);
        github.replies("Issue", "issue_42");

        let json = guess(&sandbox);

        let origin = json!({"from": "pr_body", "pr": 1});
        let matches = [found("login", "#42", "Fix the login", &origin)];
        let expected = if matched { &matches[..] } else { &[] };
        assert_eq!(json["matches"], json!(expected), "{scope}: {body}");
    }
}

#[test]
fn a_project_without_a_tracker_is_the_same_error_as_for_link() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");

    let guess = sandbox.moira_in("home/moira", &GUESS);
    let link = ["link", "ENG-1", "--branch", "feature", "--json"];
    let link = sandbox.moira_in("home/moira", &link);

    assert_eq!(guess.json(), link.json());
    assert_eq!(guess.json()["error"]["kind"], "usage");
    assert_eq!(guess.code, Some(2));
}

#[test]
fn guess_takes_neither_a_key_nor_a_branch() {
    let sandbox = Sandbox::with_stub_wt("0.84.0");
    for args in [
        &["link", "--guess", "ENG-1"][..],
        &["link", "--guess", "--branch", "feature"],
        &["link"],
    ] {
        assert_eq!(sandbox.moira(args).code, Some(2), "{args:?}");
    }
}

/// moira in a terminal of its own.
struct Terminal {
    child: Child,
    screen: File,
    /// Everything on it so far, with what was typed.
    shown: String,
}

impl Terminal {
    fn start(sandbox: &Sandbox, folder: &str, args: &[&str]) -> Self {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
        let screen = openpt(flags).expect("open a terminal");
        grantpt(&screen).unwrap();
        unlockpt(&screen).unwrap();
        let inside = File::from(ioctl_tiocgptpeer(&screen, flags).unwrap());
        let child = sandbox
            .command(env!("CARGO_BIN_EXE_moira"))
            .current_dir(sandbox.dir(folder))
            .args(args)
            .stdin(Stdio::from(inside.try_clone().unwrap()))
            .stdout(Stdio::from(inside.try_clone().unwrap()))
            .stderr(Stdio::from(inside))
            .spawn()
            .expect("run moira");
        Self {
            child,
            screen: screen.into(),
            shown: String::new(),
        }
    }

    /// Reads on. False once moira ended.
    fn read(&mut self) -> bool {
        let mut bytes = [0; 4096];
        // It fails when nobody has the other end any more.
        let length = self.screen.read(&mut bytes).unwrap_or(0);
        let text = String::from_utf8_lossy(&bytes[..length]).replace('\r', "");
        self.shown.push_str(&text);
        length > 0
    }

    /// Waits for this question and types the answer.
    fn answer(&mut self, question: &str, answer: &str) {
        self.wait_for(question);
        self.screen.write_all(answer.as_bytes()).unwrap();
    }

    fn wait_for(&mut self, question: &str) {
        while !self.shown.ends_with(&format!("{question} [y/N] ")) {
            assert!(self.read(), "never asked {question}: {}", self.shown);
        }
    }

    /// Everything it showed, once it ended well.
    fn finish(self) -> String {
        self.finish_with(0)
    }

    fn finish_with(mut self, code: i32) -> String {
        while self.read() {}
        let status = self.child.wait().unwrap();
        assert_eq!(status.code(), Some(code), "{}", self.shown);
        self.shown
    }
}

#[test]
fn each_match_is_confirmed_on_its_own() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-1", "eng-2", "eng-3", "plain"]);
    let path = sandbox.path("home/moira");

    let args = ["link", "--guess", "--project", "moira"];
    // It is a Project from now on.
    sandbox.moira_in("home/moira", &["list"]);
    let mut terminal = Terminal::start(&sandbox, "home", &args);
    terminal.answer("Link eng-1 to ENG-1?", "y\n");
    terminal.answer("Link eng-2 to ENG-2?", "\n");
    terminal.wait_for("Link eng-3 to ENG-3?");
    // The first is stored already, and somebody else is faster with the last.
    let stored = json!({"worktrees": {"eng-1": {"issue": "ENG-1"}}});
    assert_eq!(sandbox.state_of("home/moira"), stored);
    sandbox.moira_in("home/moira", &["link", "OPS-7", "--branch", "eng-3"]);
    terminal.answer("Link eng-3 to ENG-3?", "yes\n");

    assert_eq!(
        terminal.finish(),
        format!(
            "\
eng-1  ENG-1  First  (from the branch's name)
Link eng-1 to ENG-1? [y/N] y
eng-1 is for ENG-1
eng-2  ENG-2  Second  (from the branch's name)
Link eng-2 to ENG-2? [y/N] 
eng-3  ENG-3  Third  (from the branch's name)
Link eng-3 to ENG-3? [y/N] yes
warning: eng-3 was linked to OPS-7 in the meantime, so it stays that
plain  no Issue found
  to link it: moira link KEY --branch plain --project {path}
"
        )
    );
    let stored = json!({"worktrees": {
        "eng-1": {"issue": "ENG-1"},
        "eng-3": {"issue": "OPS-7"},
    }});
    assert_eq!(sandbox.state_of("home/moira"), stored);
    // Nothing but questions went out.
    let mut paths = linear.server.take_paths();
    paths.extend(github.server.take_paths());
    let operations = ["IssueByBranch", "IssuesByKey", "PullRequests"];
    assert_eq!(paths, operations.map(Linear::operation));
}

#[test]
fn a_branch_deleted_while_deciding_is_not_linked() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-1"]);

    let mut terminal = Terminal::start(&sandbox, "home/moira", &["link", "--guess"]);
    terminal.wait_for("Link eng-1 to ENG-1?");
    let folder = sandbox.path("home/moira.eng-1");
    sandbox.run_in("home/moira", "git", &["worktree", "remove", &folder]);
    sandbox.run_in("home/moira", "git", &["branch", "--quiet", "-D", "eng-1"]);
    terminal.answer("Link eng-1 to ENG-1?", "y\n");

    let shown = terminal.finish();
    assert!(
        shown.contains("there is no branch eng-1 any more"),
        "{shown}"
    );
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_link_that_cannot_be_stored_does_not_end_the_rest() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-1", "eng-2", "plain"]);

    let mut terminal = Terminal::start(&sandbox, "home/moira", &["link", "--guess"]);
    terminal.wait_for("Link eng-1 to ENG-1?");
    let lock = File::open(sandbox.dir("state/moira/state.lock")).unwrap();
    lock.lock().unwrap();
    terminal.answer("Link eng-1 to ENG-1?", "y\n");
    terminal.wait_for("Link eng-2 to ENG-2?");
    drop(lock);
    terminal.answer("Link eng-2 to ENG-2?", "y\n");

    let shown = terminal.finish_with(1);
    assert!(
        shown.contains("error: the Worktree isn't linked to ENG-1"),
        "{shown}"
    );
    assert!(shown.contains("plain  no Issue found"), "{shown}");
    let stored = json!({"worktrees": {"eng-2": {"issue": "ENG-2"}}});
    assert_eq!(sandbox.state_of("home/moira"), stored);
}

#[test]
fn the_end_of_the_input_confirms_nothing() {
    let linear = Linear::start();
    let github = Github::start();
    let sandbox = sandbox(&linear, &github, &["eng-1", "eng-2"]);

    let mut terminal = Terminal::start(&sandbox, "home/moira", &["link", "--guess"]);
    terminal.answer("Link eng-1 to ENG-1?", "\x04");

    let shown = terminal.finish();
    assert!(shown.contains("eng-2  ENG-2  Second"), "{shown}");
    assert!(!shown.contains("Link eng-2"), "{shown}");
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

/// Orbit has no lookup by branch.
#[test]
fn a_tracker_without_branches_is_only_asked_for_the_keys() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = orbit_sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9-model");
    sandbox.worktree("home/moira", "plain");

    let run: Run = sandbox.moira_in("home/moira", &GUESS);

    let json = run.json();
    assert_eq!(json["matches"][0]["key"], "MOIRA-9");
    assert_eq!(json["unmatched"], json!([no_match("plain")]));
    assert_eq!(run.code, Some(0), "{run:?}");

    // What Orbit said about itself is remembered.
    let first = orbit.server.take_paths();
    guess(&sandbox);
    let second = orbit.server.take_paths();
    assert!(second.len() < first.len(), "{first:?} {second:?}");
}

//! What `moira list --json` has for the dashboard of the plugin: what else the Trackers
//! say about Issues, what disagrees, and the accounts in their order.

use std::fs;

use serde_json::{Value, json};

use crate::http::{Github, Linear, Orbit, USER_ID};
use crate::sandbox::{Sandbox, refresh, sandbox};
use crate::{github, linear};

const TIME: &str = "2020-01-02T03:04:05.678Z";
/// The same in milliseconds since 1970.
const MILLISECONDS: u64 = 1_577_934_245_678;

/// The first Project of `moira list` after a refresh.
fn refreshed(sandbox: &Sandbox) -> Value {
    assert_eq!(refresh(sandbox).code, Some(0));
    row(sandbox)
}

fn row(sandbox: &Sandbox) -> Value {
    sandbox.moira(&["list", "--json"]).json()["projects"][0].clone()
}

/// What else the Tracker says about the first of my Issues.
fn facts(sandbox: &Sandbox) -> Value {
    let row = refreshed(sandbox);
    let issue = &row["issues"][0];
    json!([
        issue["priority"],
        issue["updated_at"],
        issue["labels"],
        issue["assignees"],
    ])
}

#[test]
fn facts_of_linear() {
    let linear = Linear::start();
    let mut mine = Linear::fixture("mine");
    mine["data"]["issues"]["nodes"][0]["updatedAt"] = json!(TIME);
    let operation = Linear::operation("Issues");
    linear.server.reply(&operation, 200, &mine.to_string());
    assert_eq!(
        facts(&linear::sandbox(&linear)),
        json!(["high", MILLISECONDS, ["bug", "api"], ["Ada Lovelace"]])
    );
}

/// Orbit knows labels and people by their IDs.
#[test]
fn facts_of_orbit() {
    let orbit = Orbit::start();
    let mut mine: Value = serde_json::from_str(&crate::http::fixture("mine_1")).unwrap();
    mine["items"][0]["updated_at"] = json!(TIME);
    orbit.server.reply(&Orbit::mine(), 200, &mine.to_string());
    assert_eq!(
        facts(&sandbox(&orbit)),
        json!(["high", MILLISECONDS, ["bug", "api"], ["Ada Lovelace"]])
    );
}

/// It has no priorities.
#[test]
fn facts_of_github() {
    let github = Github::start();
    let mut mine = Github::fixture("mine");
    mine["data"]["repository"]["issues"]["nodes"][0]["updatedAt"] = json!(TIME);
    github.answers("Issues", &mine);
    assert_eq!(
        facts(&github::sandbox(&github)),
        json!([null, MILLISECONDS, ["bug", "api"], ["octocat", "hubot"]])
    );
}

/// The keys of my Issues, each with whether it is in the current cycle.
fn cycles(sandbox: &Sandbox) -> Vec<(String, Option<bool>)> {
    let row = refreshed(sandbox);
    let issues = row["issues"].as_array().unwrap().iter();
    let cycles = issues.map(|issue| {
        let key = issue["key"].as_str().unwrap().to_owned();
        (key, issue["is_in_current_cycle"].as_bool())
    });
    cycles.collect()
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
            issue["cycle_id"] = json!(cycle);
            issue
        })
        .collect();
    // One without a cycle.
    issues.push(Orbit::issue_9("Todo", &[USER_ID]));
    let reply = json!({"items": issues, "next_cursor": null});
    orbit.server.reply(&Orbit::mine(), 200, &reply.to_string());
    let cycle = |id: &str, start: &str, end: &str| json!({"id": id, "number": 1, "starts_at": start, "ends_at": end});
    let reply = json!({"items": [
        cycle("past", "2020-01-01T00:00:00Z", "2020-01-15T00:00:00.000Z"),
        cycle("now", "2020-01-15T00:00:00.000Z", "2999-01-01T00:00:00Z"),
        cycle("next", "2999-01-01T00:00:00Z", "2999-01-15T00:00:00Z"),
    ]});
    orbit
        .server
        .reply(&Orbit::cycles(), 200, &reply.to_string());

    let expected = [
        ("MOIRA-20", Some(false)),
        ("MOIRA-21", Some(true)),
        ("MOIRA-22", Some(false)),
        ("MOIRA-9", Some(false)),
    ];
    assert_eq!(
        cycles(&sandbox(&orbit)),
        expected.map(|(key, is_in_it)| (key.to_owned(), is_in_it))
    );
}

/// Such as one from before Orbit had them.
#[test]
fn an_orbit_without_cycles_still_has_issues() {
    let orbit = Orbit::start();
    orbit.fails(&Orbit::cycles(), 404, "not_found");
    let found = cycles(&sandbox(&orbit));
    assert_eq!(
        found,
        ["MOIRA-9", "MOIRA-6"].map(|key| (key.to_owned(), None))
    );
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
    let operation = Linear::operation("Issues");
    linear.server.reply(&operation, 200, &mine.to_string());
    let expected = [("ENG-12", Some(false)), ("OPS-7", Some(true))];
    assert_eq!(
        cycles(&linear::sandbox(&linear)),
        expected.map(|(key, is_in_it)| (key.to_owned(), is_in_it))
    );
}

#[test]
fn a_done_issue_is_a_mismatch_until_the_commits_are_merged() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "research");
    let folder = "home/moira.research";
    sandbox.moira_in(folder, &["link", "MOIRA-3"]);
    let mismatch = || row(&sandbox)["worktrees"][0]["mismatch"].clone();
    refreshed(&sandbox);
    assert_eq!(mismatch(), Value::Null);

    fs::write(sandbox.dir(folder).join("notes"), "one\n").unwrap();
    sandbox.run_in(folder, "git", &["add", "notes"]);
    sandbox.commit(folder, "Take notes");
    let warning = "The Issue is done, but there are commits outside the default branch \
                   and no PR";
    assert_eq!(mismatch(), warning);

    // Then the commit itself still isn't there, but its change is.
    let merge = ["merge", "--squash", "--quiet", "research"];
    sandbox.run_in("home/moira", "git", &merge);
    sandbox.commit("home/moira", "Notes");
    assert_eq!(mismatch(), Value::Null);
}

/// A guess can be wrong, so it warns of nothing.
#[test]
fn a_guessed_issue_is_no_mismatch() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-3-research");
    let folder = "home/moira.moira-3-research";
    fs::write(sandbox.dir(folder).join("notes"), "one\n").unwrap();
    sandbox.run_in(folder, "git", &["add", "notes"]);
    sandbox.commit(folder, "Take notes");

    let worktree = refreshed(&sandbox)["worktrees"][0].clone();

    assert_eq!(worktree["issue"]["state"], "Done");
    assert_eq!(worktree["mismatch"], Value::Null);
}

#[test]
fn the_accounts_projects_use_come_in_the_order_of_the_config() {
    let sandbox = Sandbox::new();
    let mut config =
        "[dashboard]\ncurrent_cycle = true\nview_order = [\"work\", \"worktrees\", \"spare\"]\n"
            .to_owned();
    for account in ["alpha", "lab", "spare", "work"] {
        config += &format!("[tracker.{account}]\nkind = \"linear\"\n");
        if account != "spare" {
            sandbox.repo(&format!("home/{account}"));
            let path = sandbox.path(&format!("home/{account}"));
            config += &format!("[project.{path:?}]\naccount = \"{account}\"\nscope = [\"ENG\"]\n");
        }
    }
    sandbox.config(&config);

    let run = sandbox.moira(&["list", "--json"]);
    let listed = run.json();

    assert_eq!(
        listed["dashboard"],
        json!({"current_cycle": true, "accounts": ["work", "alpha", "lab"]}),
        "{run:?}"
    );
    assert_eq!(listed["projects"][0]["account"], "alpha");
}

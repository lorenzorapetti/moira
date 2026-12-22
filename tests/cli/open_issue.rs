//! `moira open KEY`: making or finding the Worktree of an Issue.

use std::fs::{self, File};

use serde_json::{Value, json};

use crate::http::{COLLEAGUE_ID, Orbit, fixture};
use crate::sandbox::{Run, Sandbox, writes};

/// A sandbox with the repo `home/moira`, a Project bound to this Orbit.
fn sandbox(orbit: &Orbit) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    sandbox.moira_in("home/moira", &["list"]);
    sandbox
}

/// What `moira open --json` says about a Worktree of `home/moira`. A new one is
/// for MOIRA-9 as `has_issue_9` has it, so that is Started.
fn opened(sandbox: &Sandbox, branch: &str, created: bool, warnings: &[&str]) -> Value {
    let writes = match created {
        true => writes("moved", "skipped: already mine"),
        false => json!([]),
    };
    json!({
        "project": "moira",
        "project_path": sandbox.path("home/moira"),
        "branch": branch,
        "path": sandbox.path(&format!("home/moira.{branch}")),
        "created": created,
        "tab": null,
        "session_id": null,
        "writes": writes,
        "warnings": warnings,
    })
}

#[test]
fn a_key_gets_a_worktree_named_after_the_issue_and_linked_to_it() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);

    let run = sandbox.moira_in("home/moira", &["open", "moira-9", "--no-tab", "--json"]);

    let branch = "moira-9-write-the-guide";
    assert_eq!(run.json(), opened(&sandbox, branch, true, &[]));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {branch: {"issue": "MOIRA-9"}}})
    );
}

fn open(sandbox: &Sandbox, key: &str) -> Run {
    sandbox.moira_in("home/moira", &["open", key, "--no-tab", "--json"])
}

fn assert_error(run: &Run, kind: &str, message: &str) {
    assert_eq!(
        run.json(),
        json!({"error": {"kind": kind, "message": message}})
    );
}

/// The stored Issue Links of `home/moira`, by branch.
fn links(sandbox: &Sandbox) -> Value {
    let state = sandbox.state_of("home/moira");
    let worktrees = state["worktrees"].as_object().cloned().unwrap_or_default();
    let links = worktrees.into_iter();
    links
        .map(|(branch, records)| (branch, records["issue"].clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

#[test]
fn the_worktree_with_a_stored_link_is_opened() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    // The guess counts only without a stored link.
    for branch in ["feature", "moira-9-guess"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.moira_in("home/moira.feature", &["link", "MOIRA-9"]);
    // Nothing to store, so nothing to wait for.
    let lock = File::open(sandbox.dir("state/moira/state.lock")).unwrap();
    lock.lock().unwrap();

    let run = open(&sandbox, "MOIRA-9");

    assert_eq!(run.json(), opened(&sandbox, "feature", false, &[]));
    assert_eq!(run.code, Some(0));
    assert_eq!(links(&sandbox), json!({"feature": "MOIRA-9"}));
}

#[test]
fn or_else_the_worktree_with_a_guess_is_opened_and_linked() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    // The name says MOIRA-9, but the user said otherwise.
    for branch in ["moira-9-other", "fix-moira-9"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.moira_in("home/moira.moira-9-other", &["link", "MOIRA-3"]);

    let run = open(&sandbox, "MOIRA-9");

    assert_eq!(run.json(), opened(&sandbox, "fix-moira-9", false, &[]));
    assert_eq!(run.code, Some(0));
    assert_eq!(
        links(&sandbox),
        json!({"moira-9-other": "MOIRA-3", "fix-moira-9": "MOIRA-9"})
    );
}

#[test]
fn several_worktrees_for_the_issue_are_ambiguous() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    for branch in ["a", "b", "moira-9", "moira-9-guess"] {
        sandbox.worktree("home/moira", branch);
    }

    let message = "several Worktrees are for MOIRA-9, open one by its branch: ";
    let run = open(&sandbox, "MOIRA-9");
    assert_error(
        &run,
        "ambiguous_worktree",
        &format!("{message}moira-9, moira-9-guess"),
    );
    assert_eq!(run.code, Some(1));
    assert_eq!(links(&sandbox), json!({}));

    // Otherwise there would be no way to open this one.
    let run = open(&sandbox, "moira-9");
    assert_eq!(run.json(), opened(&sandbox, "moira-9", false, &[]));
    sandbox.moira_in("home/moira.moira-9", &["unlink"]);

    for branch in ["a", "b"] {
        sandbox.moira_in(&format!("home/moira.{branch}"), &["link", "MOIRA-9"]);
    }
    let run = open(&sandbox, "MOIRA-9");
    assert_error(&run, "ambiguous_worktree", &format!("{message}a, b"));
}

#[test]
fn a_done_issue_warns_but_still_opens() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);

    let branch = "moira-3-research-the-api";
    for created in [true, false] {
        let run = open(&sandbox, "MOIRA-3");
        let warnings = ["MOIRA-3 is already Done"];
        let mut expected = opened(&sandbox, branch, created, &warnings);
        if created {
            expected["writes"] = writes("skipped: already done", "skipped: already done");
        }
        assert_eq!(run.json(), expected);
        assert_eq!(run.code, Some(0));
    }
    assert_eq!(links(&sandbox), json!({branch: "MOIRA-3"}));
}

#[test]
fn a_failing_tracker_stops_only_a_new_worktree() {
    let orbit = Orbit::start();
    orbit.fails(&Orbit::issue("MOIRA-9"), 404, "not_found");
    let sandbox = sandbox(&orbit);
    let reason = "Orbit has no Issue MOIRA-9, or the token has no access to it";

    let run = open(&sandbox, "MOIRA-9");
    assert_error(&run, "not_found", reason);
    assert_eq!(run.code, Some(1));
    assert_eq!(links(&sandbox), json!({}));

    sandbox.worktree("home/moira", "moira-9");
    let run = open(&sandbox, "MOIRA-9");
    let warning = format!("can't tell whether MOIRA-9 is done: {reason}");
    assert_eq!(run.json(), opened(&sandbox, "moira-9", false, &[&warning]));
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_locked_state_leaves_the_worktree_and_says_how_to_link_it() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    let lock = File::open(sandbox.dir("state/moira/state.lock")).unwrap();
    lock.lock().unwrap();

    let run = open(&sandbox, "MOIRA-9");

    assert_eq!(run.code, Some(0), "{run:?}");
    let json = run.json();
    assert_eq!(json["created"], true);
    assert_eq!(json["warnings"].as_array().unwrap().len(), 1);
    let warning = json["warnings"][0].as_str().unwrap();
    let (reason, command) = warning.split_once(" To link it, run `moira ").unwrap();
    assert!(
        reason.starts_with("the Worktree isn't linked to MOIRA-9: another moira kept "),
        "{warning}"
    );
    assert_eq!(links(&sandbox), json!({}));

    // The command does it, from anywhere.
    lock.unlock().unwrap();
    let command: Vec<&str> = command.strip_suffix('`').unwrap().split(' ').collect();
    let run = sandbox.moira(&command);
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(
        links(&sandbox),
        json!({"moira-9-write-the-guide": "MOIRA-9"})
    );
}

#[test]
fn a_branch_linked_to_another_issue_is_not_taken_over() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    let branch = "moira-9-write-the-guide";
    sandbox.worktree("home/moira", branch);
    sandbox.moira_in(&format!("home/moira.{branch}"), &["link", "MOIRA-3"]);

    let run = open(&sandbox, "MOIRA-9");

    assert_error(
        &run,
        "usage",
        &format!(
            "{branch}, the branch for MOIRA-9, is linked to MOIRA-3: open it by its name, or \
             link it to MOIRA-9 first"
        ),
    );
    assert_eq!(run.code, Some(2));
    assert_eq!(links(&sandbox), json!({branch: "MOIRA-3"}));
}

#[test]
fn outside_a_project_the_scopes_decide() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    sandbox.repo("home/other");
    sandbox.moira_in("home/other", &["list"]);
    let open = |args: &[&str]| sandbox.moira(&[&["open", "--no-tab", "--json"], args].concat());
    let branch = "moira-9-write-the-guide";

    // Only one Project has the scope.
    let run = open(&["MOIRA-9"]);
    assert_eq!(run.json(), opened(&sandbox, branch, true, &[]));

    for argument in ["ENG-9", "feature"] {
        let run = open(&[argument]);
        assert_eq!(run.json()["error"]["kind"], "not_a_project", "{run:?}");
        assert_eq!(run.code, Some(1));
    }

    let file = sandbox.dir("config/moira/config.toml");
    let config = fs::read_to_string(&file).unwrap();
    let path = sandbox.path("home/other");
    let binding = format!("[project.{path:?}]\naccount = \"lab\"\nscope = [\"MOIRA\"]\n");
    fs::write(&file, config + &binding).unwrap();
    let run = open(&["MOIRA-9"]);
    let paths = [sandbox.path("home/moira"), path].join(", ");
    assert_error(
        &run,
        "ambiguous_project",
        &format!("several Projects can have MOIRA-9, choose one with --project: {paths}"),
    );
    assert_eq!(run.code, Some(1));

    let run = open(&["MOIRA-9", "--project", "moira"]);
    assert_eq!(run.json(), opened(&sandbox, branch, false, &[]));
}

#[test]
fn inside_a_project_its_own_keys_decide() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.repo("home/other");

    // It has no Tracker, so this is a branch.
    let args = ["open", "MOIRA-9", "--no-tab", "--json"];
    let run = sandbox.moira_in("home/other", &args);

    let json = run.json();
    assert_eq!(json["project"], "other", "{run:?}");
    assert_eq!(json["branch"], "MOIRA-9");
    assert!(orbit.server.take_requests().is_empty());
}

#[test]
fn list_shows_the_issue_as_open_read_it() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);

    open(&sandbox, "MOIRA-3");

    let list = sandbox.moira(&["list", "--json"]).json();
    let issue = &list["projects"][0]["worktrees"][0]["issue"];
    assert_eq!(issue["title"], "Research the API");
    assert_eq!(issue["guess"], false);
}

#[test]
fn an_existing_branch_with_the_typed_name_wins() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    // Without a Worktree, and another one is linked to the Issue.
    sandbox.run_in("home/moira", "git", &["branch", "moira-9"]);
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira.feature", &["link", "MOIRA-9"]);

    let run = open(&sandbox, "MOIRA-9");
    assert_eq!(run.json(), opened(&sandbox, "feature", false, &[]));
    let run = open(&sandbox, "moira-9");
    assert_eq!(run.json(), opened(&sandbox, "moira-9", true, &[]));
}

/// The hand-off to the plugin opens the branch by its name too.
#[test]
fn a_branch_named_like_a_key_keeps_its_link_to_another_issue() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-9");
    sandbox.moira_in("home/moira.moira-9", &["link", "MOIRA-3"]);

    let run = open(&sandbox, "moira-9");

    assert_eq!(run.json(), opened(&sandbox, "moira-9", false, &[]));
    assert_eq!(links(&sandbox), json!({"moira-9": "MOIRA-3"}));
    // Only a branch now, so its Tracker isn't asked.
    assert!(orbit.server.take_requests().is_empty());
}

#[test]
fn a_linked_branch_without_a_worktree_gets_one_again() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    for branch in ["feature", "gone", "other"] {
        sandbox.run_in("home/moira", "git", &["branch", branch]);
        let args = ["link", "MOIRA-9", "--branch", branch];
        assert_eq!(sandbox.moira_in("home/moira", &args).code, Some(0));
    }
    // The link of a branch that is gone means nothing.
    sandbox.run_in("home/moira", "git", &["branch", "--quiet", "-D", "gone"]);

    let run = open(&sandbox, "MOIRA-9");
    assert_error(
        &run,
        "ambiguous_worktree",
        "several branches are linked to MOIRA-9, open one by its name: feature, other",
    );
    assert_eq!(run.code, Some(1));

    sandbox.moira_in("home/moira", &["unlink", "--branch", "other"]);
    let run = open(&sandbox, "MOIRA-9");
    assert_eq!(run.json(), opened(&sandbox, "feature", true, &[]));
    assert_eq!(run.code, Some(0));
}

#[test]
fn only_a_new_worktree_starts_the_issue() {
    let orbit = Orbit::start();
    orbit.has_issue_9_in("Todo", &[COLLEAGUE_ID]);
    let sandbox = sandbox(&orbit);

    let run = open(&sandbox, "MOIRA-9");
    assert_eq!(run.json()["writes"], writes("moved", "assigned"));
    assert_eq!(orbit.take_changes().len(), 1);

    // As if somebody moved it back.
    let run = open(&sandbox, "MOIRA-9");
    assert_eq!(run.json()["created"], false);
    assert_eq!(run.json()["writes"], json!([]));

    // A branch only has a guess, which isn't the user naming the Issue.
    let run = open(&sandbox, "moira-9-again");
    assert_eq!(run.json()["created"], true);
    assert_eq!(run.json()["writes"], json!([]));
    assert!(orbit.take_changes().is_empty());
}

#[test]
fn start_can_be_turned_off() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let new = |account: &str, project: &str| {
        let sandbox = sandbox(&orbit);
        sandbox.configure_start(account, project);
        sandbox
    };
    let off = "start_on_open = false";
    let on = "start_on_open = true";
    for (account, project, args, starts) in [
        ("", "", &["--no-start"][..], false),
        (on, "", &["--no-start"], false),
        (off, "", &[], false),
        ("", off, &[], false),
        (on, off, &[], false),
        (off, on, &[], true),
    ] {
        let sandbox = new(account, project);
        let args = [&["open", "MOIRA-9", "--no-tab", "--json"], args].concat();
        let run = sandbox.moira_in("home/moira", &args);
        let json = run.json();
        assert_eq!(json["created"], true, "{run:?}");
        assert_eq!(json["writes"] != json!([]), starts, "{account} {project}");
        assert_eq!(orbit.take_changes().len(), usize::from(starts));
    }
}

#[test]
fn a_start_that_finds_the_issue_done_says_so() {
    let orbit = Orbit::start();
    orbit.has_issue_9_in("Done", &[]);
    let sandbox = sandbox(&orbit);
    sandbox.run_in("home/moira", "git", &["branch", "moira-9"]);
    // Only the Start gets to read it.
    let error = fixture("rate_limited");
    let server = &orbit.server;
    server.reply_once(&Orbit::issue("MOIRA-9"), 500, "", &error);

    let run = open(&sandbox, "moira-9");

    assert_eq!(
        run.json()["warnings"],
        json!([
            "can't tell whether MOIRA-9 is done: Orbit answered 500: Try again later.",
            "MOIRA-9 is already Done",
        ])
    );
}

#[test]
fn a_failed_start_leaves_the_worktree() {
    let orbit = Orbit::start();
    orbit.has_issue_9_in("Todo", &[]);
    orbit.fails(&Orbit::change("MOIRA-9"), 403, "insufficient_scope");
    let reason = "Orbit doesn't let the token do this: The token has no tasks:write.";
    let branch = "moira-9-write-the-guide";

    let sandbox_json = sandbox(&orbit);
    let run = open(&sandbox_json, "MOIRA-9");
    let failed = format!("failed: {reason}");
    let mut expected = opened(&sandbox_json, branch, true, &[]);
    expected["writes"] = writes(&failed, &failed);
    for part in 0..2 {
        expected["writes"][part]["error_kind"] = json!("auth");
    }
    assert_eq!(run.json(), expected);
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(links(&sandbox_json), json!({branch: "MOIRA-9"}));

    let sandbox = sandbox(&orbit);
    let run = sandbox.moira_in("home/moira", &["open", "MOIRA-9", "--no-tab"]);
    let path = sandbox.path(&format!("home/moira.{branch}"));
    assert_eq!(run.stdout, format!("Created Worktree {branch} at {path}\n"));
    assert_eq!(
        run.stderr,
        format!("warning: can't Start MOIRA-9: {reason}\n")
    );
    assert_eq!(run.code, Some(0));
    assert!(fs::exists(path).unwrap());
}

#[test]
fn says_in_words_that_it_started_the_issue() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);

    let run = sandbox.moira_in("home/moira", &["open", "MOIRA-9", "--no-tab"]);

    let branch = "moira-9-write-the-guide";
    let path = sandbox.path(&format!("home/moira.{branch}"));
    assert_eq!(
        run.stdout,
        format!(
            "Created Worktree {branch} at {path}\nMoved MOIRA-9 to In Progress\n\
             MOIRA-9 is already assigned to you\n"
        )
    );
    assert_eq!(run.stderr, "");
}

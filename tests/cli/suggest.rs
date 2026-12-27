//! What opening an Issue without a Worktree starts with: `moira suggest`, and then
//! `moira open --branch`.

use serde_json::{Value, json};

use crate::http::{Linear, Orbit};
use crate::linear;
use crate::sandbox::{Run, Sandbox, error, refresh, sandbox, share_the_scope, writes};

const BRANCH: &str = "moira-9-write-the-guide";

/// `moira suggest MOIRA-9` for these Projects, given by name.
fn suggest(sandbox: &Sandbox, projects: &[&str]) -> Run {
    let mut args = vec!["suggest", "MOIRA-9", "--json"];
    for project in projects {
        args.extend(["--project", project]);
    }
    sandbox.moira(&args)
}

fn sandbox_to_start(orbit: &Orbit) -> Sandbox {
    orbit.has_issue_9();
    let sandbox = sandbox(orbit);
    assert_eq!(refresh(&sandbox).code, Some(0));
    sandbox
}

#[test]
fn a_new_branch_is_named_after_the_issue() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    orbit.server.take_requests();

    let run = suggest(&sandbox, &["moira"]);

    assert_eq!(
        run.json(),
        json!({
            "key": "MOIRA-9",
            "branch": BRANCH,
            "worktree": null,
            "projects": [{
                "project": "moira",
                "project_path": sandbox.path("home/moira"),
                "linked": null,
            }],
            "warnings": [],
        })
    );
    // The cache has the title.
    assert!(orbit.server.take_requests().is_empty());

    let run = sandbox.moira_in("home/moira", &["suggest", "moira-9"]);
    assert_eq!(run.stdout, format!("{BRANCH}\n"));
}

#[test]
fn an_issue_that_is_not_in_the_cache_is_read() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    assert_eq!(suggest(&sandbox, &["moira"]).json()["branch"], BRANCH);
}

#[test]
fn linear_has_its_own_names() {
    let linear = Linear::start();
    linear.replies("SuggestedBranch", "branch");
    let sandbox = linear::sandbox(&linear);
    assert_eq!(refresh(&sandbox).code, Some(0));
    let suggested = Linear::fixture("branch")["data"]["issue"]["branchName"].clone();
    let suggest = || sandbox.moira(&["suggest", "ENG-12", "--project=moira", "--json"]);
    assert_eq!(suggest().json()["branch"], suggested);

    // Without it, the title has to do.
    let operation = Linear::operation("SuggestedBranch");
    linear.server.reply(&operation, 500, "");
    let suggestion = suggest().json();
    assert_eq!(suggestion["branch"], "eng-12-fix-the-login");
    let warning = suggestion["warnings"][0].as_str().unwrap();
    assert!(
        warning.starts_with("the Tracker suggested no name: "),
        "{warning}"
    );
}

/// A link outlives its Worktree.
#[test]
fn a_branch_that_is_still_linked_is_known() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    sandbox.worktree("home/moira", "guide");
    sandbox.moira_in("home/moira.guide", &["link", "MOIRA-9"]);
    let remove = ["worktree", "remove", "../moira.guide"];
    sandbox.run_in("home/moira", "git", &remove);

    let suggestion = suggest(&sandbox, &["moira"]).json();

    assert_eq!(suggestion["worktree"], Value::Null);
    assert_eq!(suggestion["projects"][0]["linked"], "guide");
}

#[test]
fn a_worktree_in_any_of_the_projects_goes_before_a_new_one() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    share_the_scope(&sandbox);
    sandbox.worktree("home/other", "moira-9-guide");

    let suggestion = suggest(&sandbox, &["moira", "other"]).json();

    assert_eq!(
        suggestion["worktree"],
        json!({
            "project": "other",
            "project_path": sandbox.path("home/other"),
            "branch": "moira-9-guide",
        })
    );
    assert_eq!(suggestion["branch"], Value::Null);
}

/// As `moira open` does.
#[test]
fn a_linked_worktree_goes_before_a_guessed_one() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");
    sandbox.worktree("home/moira", "writing");
    sandbox.moira_in("home/moira.writing", &["link", "MOIRA-9"]);

    let suggestion = suggest(&sandbox, &["moira"]).json();
    assert_eq!(suggestion["worktree"]["branch"], "writing");

    sandbox.worktree("home/moira", "guide");
    sandbox.moira_in("home/moira.guide", &["link", "MOIRA-9"]);
    let (_, message) = error(&suggest(&sandbox, &["moira"]));
    assert!(
        message.starts_with("several Worktrees are for MOIRA-9"),
        "{message}"
    );
}

fn open(sandbox: &Sandbox, branch: &str) -> Run {
    let args = ["open", "MOIRA-9", "--branch", branch, "--no-tab", "--json"];
    sandbox.moira_in("home/moira", &args)
}

#[test]
fn the_worktree_gets_the_branch_the_user_chose() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);

    let opened = open(&sandbox, "guide").json();

    assert_eq!(opened["branch"], "guide");
    assert_eq!(opened["created"], true);
    assert_eq!(opened["writes"], writes("moved", "skipped: already mine"));
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"guide": {"issue": "MOIRA-9"}}})
    );
}

#[test]
fn a_branch_for_something_else_is_refused() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox_to_start(&orbit);
    sandbox.worktree("home/moira", "taken");
    sandbox.moira_in("home/moira.taken", &["link", "MOIRA-3"]);
    sandbox.worktree("home/moira", "spike");

    for (branch, problem) in [
        ("a..b", "a..b isn't a branch name"),
        ("taken", "is linked to MOIRA-3"),
        ("spike", "spike already has a Worktree"),
    ] {
        let (kind, message) = error(&open(&sandbox, branch));
        assert_eq!(kind, "usage");
        assert!(message.contains(problem), "{message}");
    }
    let state = sandbox.state_of("home/moira");
    assert_eq!(state["worktrees"], json!({"taken": {"issue": "MOIRA-3"}}));
}

#[test]
fn an_issue_that_got_a_worktree_meanwhile_gets_no_second_one() {
    let orbit = Orbit::start();
    let sandbox = sandbox_to_start(&orbit);
    sandbox.worktree("home/moira", "moira-9-guide");

    let (_, message) = error(&open(&sandbox, BRANCH));

    assert_eq!(message, "MOIRA-9 already has a Worktree: moira-9-guide");
    assert!(!sandbox.dir(&format!("home/moira.{BRANCH}")).exists());
}

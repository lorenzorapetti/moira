//! `moira cleanup --dry-run`: which Worktrees are finished, and what would happen to them.

use std::fs;

use serde_json::{Value, json};

use crate::forge;
use crate::http::{Github, Orbit};
use crate::sandbox::{Run, Sandbox, error};

/// A sandbox with the repo `home/moira`, whose `main` tracks the one of `home/remote`.
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    add_remote(&sandbox);
    sandbox.moira_in("home/moira", &["list"]);
    sandbox
}

fn add_remote(sandbox: &Sandbox) {
    sandbox.run_in("home", "git", &["clone", "--quiet", "moira", "remote"]);
    for (name, value) in [("user.name", "Test"), ("user.email", "test@example.com")] {
        sandbox.run_in("home/remote", "git", &["config", name, value]);
    }
    let remote = sandbox.path("home/remote");
    git(sandbox, "home/moira", &["remote", "add", "local", &remote]);
    git(sandbox, "home/moira", &["fetch", "--quiet", "local"]);
    let track = ["branch", "--quiet", "--set-upstream-to=local/main", "main"];
    git(sandbox, "home/moira", &track);
}

fn git(sandbox: &Sandbox, folder: &str, args: &[&str]) {
    sandbox.run_in(folder, "git", args);
}

/// Commits a file with this name in this folder.
fn commit_file(sandbox: &Sandbox, folder: &str, name: &str) {
    fs::write(sandbox.dir(folder).join(name), "content\n").unwrap();
    git(sandbox, folder, &["add", name]);
    // With the same subject, a squashed commit could be the very same one.
    sandbox.commit(folder, &format!("{name} in {folder}"));
}

/// Makes a Worktree with a commit of its own.
fn work(sandbox: &Sandbox, branch: &str) {
    sandbox.worktree("home/moira", branch);
    commit_file(sandbox, &format!("home/moira.{branch}"), branch);
}

/// Squash-merges the branch that `work` made, on the remote only.
fn merge(sandbox: &Sandbox, branch: &str) {
    commit_file(sandbox, "home/remote", branch);
}

fn rev(sandbox: &Sandbox, folder: &str, name: &str) -> String {
    let output = sandbox
        .command("git")
        .current_dir(sandbox.dir(folder))
        .args(["rev-parse", name])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Runs the dry run in the Project with these arguments too.
fn cleanup(sandbox: &Sandbox, args: &[&str]) -> Run {
    let args = [&["cleanup", "--dry-run", "--json"], args].concat();
    sandbox.moira_in("home/moira", &args)
}

/// The branch, the outcome, the kind of the reason and what happens to the branch, for
/// each Worktree.
fn short(run: &Run) -> Value {
    let json = run.json();
    let worktrees = json["worktrees"]
        .as_array()
        .unwrap_or_else(|| panic!("{run:?}"));
    let short = worktrees.iter().map(|found| {
        json!([
            found["branch"],
            found["outcome"],
            found["reason"]["kind"],
            found["branch_outcome"],
        ])
    });
    short.collect()
}

#[test]
fn lists_the_finished_worktrees_and_removes_nothing() {
    let sandbox = sandbox();
    for branch in ["dirty", "gone", "locked", "merged", "unmerged"] {
        work(&sandbox, branch);
    }
    sandbox.worktree("home/moira", "new");
    for branch in ["dirty", "locked", "merged"] {
        merge(&sandbox, branch);
    }
    fs::write(sandbox.dir("home/moira.dirty/notes"), "").unwrap();
    let lock = ["worktree", "lock", "../moira.locked"];
    git(&sandbox, "home/moira", &lock);
    fs::remove_dir_all(sandbox.dir("home/moira.gone")).unwrap();
    let list = sandbox.moira(&["list", "--json"]).stdout;

    let run = cleanup(&sandbox, &[]);

    assert_eq!(
        short(&run),
        json!([
            ["dirty", "kept", "uncommitted_changes", null],
            ["gone", "would_remove", "folder_gone", null],
            ["locked", "kept", "locked", null],
            [
                "merged",
                "would_remove",
                "changes_in_default_branch",
                "deleted"
            ],
        ])
    );
    assert_eq!(
        run.json()["worktrees"][3],
        json!({
            "project": "moira",
            "project_path": sandbox.path("home/moira"),
            "branch": "merged",
            "outcome": "would_remove",
            "reason": {"kind": "changes_in_default_branch", "message": "its changes are in main"},
            "branch_outcome": "deleted",
            "head": rev(&sandbox, "home/moira.merged", "HEAD"),
            "tabs": [],
            "mismatches": [],
            "warnings": [],
        })
    );
    assert_eq!(run.json()["errors"], json!([]));
    assert_eq!(run.json()["warnings"], json!([]));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(sandbox.moira(&["list", "--json"]).stdout, list);
    assert!(sandbox.dir("home/moira.merged/merged").exists());

    let run = sandbox.moira_in("home/moira", &["cleanup", "--dry-run"]);
    assert_eq!(
        run.stdout,
        "\
moira  dirty  kept: it has uncommitted changes
moira  gone  would be removed, with its branch if that is merged: its folder is gone
moira  locked  kept: it is locked
moira  merged  would be removed with its branch: its changes are in main
"
    );
    assert_eq!(run.stderr, "");
}

#[test]
fn says_when_nothing_is_finished() {
    let sandbox = sandbox();
    sandbox.worktree("home/moira", "new");
    // Now `new` is behind it.
    merge(&sandbox, "other");

    let run = sandbox.moira_in("home/moira", &["cleanup", "--dry-run"]);

    assert_eq!(run.stdout, "No Worktree is finished\n");
    assert_eq!(run.code, Some(0));
}

#[test]
fn fetches_only_the_default_branch_without_pruning() {
    let sandbox = sandbox();
    git(&sandbox, "home/remote", &["branch", "old"]);
    git(&sandbox, "home/moira", &["fetch", "--quiet", "local"]);
    git(&sandbox, "home/remote", &["branch", "-D", "--quiet", "old"]);
    git(&sandbox, "home/remote", &["branch", "another"]);
    git(&sandbox, "home/moira", &["config", "fetch.prune", "true"]);
    merge(&sandbox, "feature");
    let main = rev(&sandbox, "home/moira", "refs/heads/main");

    let run = cleanup(&sandbox, &[]);

    assert_eq!(run.stderr, "");
    let merged = rev(&sandbox, "home/remote", "main");
    assert_ne!(merged, main);
    assert_eq!(rev(&sandbox, "home/moira", "local/main"), merged);
    assert_eq!(rev(&sandbox, "home/moira", "refs/heads/main"), main);
    assert_eq!(rev(&sandbox, "home/moira", "local/old"), main);
    let refs = sandbox.dir("home/moira/.git/refs/remotes/local");
    assert!(!refs.join("another").exists());
}

#[test]
fn a_failed_fetch_is_only_a_warning() {
    let sandbox = sandbox();
    work(&sandbox, "merged");
    merge(&sandbox, "merged");
    git(&sandbox, "home/moira", &["fetch", "--quiet", "local"]);
    fs::remove_dir_all(sandbox.dir("home/remote")).unwrap();

    let run = cleanup(&sandbox, &[]);

    let expected = json!([[
        "merged",
        "would_remove",
        "changes_in_default_branch",
        "deleted"
    ]]);
    assert_eq!(short(&run), expected);
    let warning = run.json()["worktrees"][0]["warnings"][0].clone();
    let warning = warning.as_str().unwrap();
    assert!(
        warning.starts_with("can't fetch main, so it can be out of date: "),
        "{warning}"
    );
    assert_eq!(run.stderr, format!("warning: moira: {warning}\n"));
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_named_branch_can_be_unfinished_but_must_be_safe_to_remove() {
    let sandbox = sandbox();
    sandbox.worktree("home/moira", "new");
    work(&sandbox, "unmerged");

    let run = cleanup(&sandbox, &["new"]);
    let new = json!(["new", "would_remove", "safe_to_remove", "deleted"]);
    assert_eq!(short(&run), json!([new]));
    assert_eq!(run.code, Some(0));

    let run = cleanup(&sandbox, &["unmerged", "new", "main"]);
    let main = json!(["main", "kept", "main_worktree", null]);
    let unmerged = json!(["unmerged", "kept", "unmerged_commits", null]);
    assert_eq!(short(&run), json!([main, new, unmerged]));
    let reason = &run.json()["worktrees"][2]["reason"];
    assert_eq!(reason["message"], "1 commit not in main");
    assert_eq!(run.code, Some(1));

    let run = cleanup(&sandbox, &["new", "nowhere"]);
    let message = "there is no Worktree for nowhere";
    assert_eq!(error(&run), ("usage".to_owned(), message.to_owned()));
    assert_eq!(run.code, Some(2));
}

#[test]
fn a_rebase_in_progress_keeps_the_worktree() {
    let sandbox = sandbox();
    work(&sandbox, "merged");
    merge(&sandbox, "merged");
    // The rebase stops before its first commit. `wt` still tells the branch.
    let output = sandbox
        .command("git")
        .current_dir(sandbox.dir("home/moira.merged"))
        .env("GIT_SEQUENCE_EDITOR", "echo break >")
        .args(["rebase", "--quiet", "--interactive", "main"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let kept = json!([["merged", "kept", "operation_in_progress", null]]);
    assert_eq!(short(&cleanup(&sandbox, &["merged"])), kept);
}

#[test]
fn outside_a_project_it_needs_to_know_which() {
    let sandbox = sandbox();
    sandbox.repo("home/other");
    sandbox.moira_in("home/other", &["list"]);
    for (repo, branch) in [("home/moira", "one"), ("home/other", "two")] {
        sandbox.worktree(repo, branch);
        fs::remove_dir_all(sandbox.dir(&format!("{repo}.{branch}"))).unwrap();
    }

    let run = sandbox.moira(&["cleanup", "--dry-run", "--json"]);
    let message = "this folder isn't in a Project: use --project, or --all for every Project";
    let expected = ("not_a_project".to_owned(), message.to_owned());
    assert_eq!(error(&run), expected);
    assert_eq!(run.code, Some(1));

    let one = json!(["one", "would_remove", "folder_gone", null]);
    let two = json!(["two", "would_remove", "folder_gone", null]);
    for (args, expected) in [
        (&["--project", "other"][..], json!([two])),
        (&["--all"], json!([one, two])),
        (&["--all", "two"], json!([two])),
    ] {
        let run = sandbox.moira(&[&["cleanup", "--dry-run", "--json"], args].concat());
        assert_eq!(short(&run), expected);
        assert_eq!(run.stderr, "");
    }
}

#[test]
fn all_projects_come_in_the_order_of_their_names() {
    let sandbox = Sandbox::new();
    for (repo, branch) in [("home/a/zeta", "one"), ("home/b/alpha", "two")] {
        sandbox.repo(repo);
        sandbox.moira_in(repo, &["list"]);
        sandbox.worktree(repo, branch);
        fs::remove_dir_all(sandbox.dir(&format!("{repo}.{branch}"))).unwrap();
    }

    let run = sandbox.moira(&["cleanup", "--dry-run", "--json", "--all"]);

    let one = json!(["one", "would_remove", "folder_gone", null]);
    let two = json!(["two", "would_remove", "folder_gone", null]);
    assert_eq!(short(&run), json!([two, one]));
}

#[test]
fn warns_that_it_cannot_look_for_prs_on_an_unknown_forge() {
    let sandbox = sandbox();
    work(&sandbox, "merged");
    merge(&sandbox, "merged");
    let origin = "http://127.0.0.1:1/acme/group/shop.git";
    git(&sandbox, "home/moira", &["remote", "add", "origin", origin]);

    let run = cleanup(&sandbox, &[]);

    let expected = json!([[
        "merged",
        "would_remove",
        "changes_in_default_branch",
        "deleted"
    ]]);
    assert_eq!(short(&run), expected);
    let warning = "can't look for open PRs, because moira knows no Forge at 127.0.0.1";
    let json = run.json();
    assert_eq!(json["worktrees"][0]["warnings"], json!([warning]));
    assert_eq!(json["warnings"], json!([format!("moira: {warning}")]));
    assert_eq!(run.stderr, format!("warning: moira: {warning}\n"));
    assert_eq!(run.code, Some(0));
}

#[test]
fn it_can_only_do_a_dry_run() {
    let sandbox = sandbox();
    let run = sandbox.moira_in("home/moira", &["cleanup", "--json"]);
    assert_eq!(run.json()["error"]["kind"], "usage");
    assert_eq!(run.code, Some(2));
}

#[test]
fn a_project_wt_cannot_list_is_an_error_beside_the_others() {
    let mut sandbox = sandbox();
    sandbox.stub_wt_list("echo broken >&2; exit 1");
    let run = sandbox.moira(&["cleanup", "--dry-run", "--json", "--all", "feature"]);
    let json = run.json();
    assert_eq!(json["worktrees"], json!([]));
    assert_eq!(json["errors"][0]["project"], "moira");
    assert_eq!(json["errors"][0]["error"]["kind"], "wt_failed");
    assert_eq!(run.code, Some(1));
}

/// The sandbox of `forge`, whose `main` can be fetched. Each of its three Worktrees
/// has a commit of its own.
fn with_prs(github: &Github) -> Sandbox {
    let sandbox = forge::sandbox(github);
    add_remote(&sandbox);
    for branch in ["login", "rotate-keys", "unpushed"] {
        commit_file(&sandbox, &format!("home/moira.{branch}"), branch);
    }
    sandbox
}

/// GitHub has a PR in this state for each branch, with its last commit.
fn prs(sandbox: &Sandbox, github: &Github, states: [&str; 3]) {
    let mut pages = ["login", "rotate-keys", "unpushed"].map(|branch| {
        let head = rev(sandbox, &format!("home/moira.{branch}"), "HEAD");
        json!({"headRefOid": head})
    });
    for (page, state) in pages.iter_mut().zip(states) {
        page["state"] = state.into();
        *page = forge::page(&[forge::pr_with(page)], None);
    }
    github.answers("PullRequests", &forge::reply(pages));
}

#[test]
fn a_merged_or_closed_pr_finishes_the_work() {
    let github = Github::start();
    let sandbox = with_prs(&github);
    prs(&sandbox, &github, ["MERGED", "CLOSED", "OPEN"]);

    let run = cleanup(&sandbox, &[]);

    let login = json!(["login", "would_remove", "pr_merged", "deleted"]);
    let rotate = json!(["rotate-keys", "would_remove", "pr_closed", "kept"]);
    assert_eq!(short(&run), json!([login, rotate]));
    assert_eq!(run.stderr, "");

    // A commit after the merge.
    commit_file(&sandbox, "home/moira.login", "more");
    let run = sandbox.moira_in("home/moira", &["cleanup", "--dry-run"]);
    assert_eq!(
        run.stdout,
        "\
moira  login  kept: 2 commits not in main, and merged PR #51 ends at another commit
moira  rotate-keys  would be removed, but its branch is kept: PR #51 was closed without merging
"
    );
}

#[test]
fn an_old_answer_about_a_pr_does_not_count() {
    let github = Github::start();
    let sandbox = with_prs(&github);
    prs(&sandbox, &github, ["MERGED", "MERGED", "MERGED"]);
    sandbox.moira(&["refresh"]);
    merge(&sandbox, "login");
    let rejected = json!({"message": "Something went wrong"}).to_string();
    let operation = Github::operation("PullRequests");
    github.server.reply(&operation, 502, &rejected);

    let run = cleanup(&sandbox, &[]);

    assert_eq!(short(&run), json!([["login", "kept", "pr_unknown", null]]));
    assert_eq!(
        run.stderr,
        "warning: 127.0.0.1 (GitHub): GitHub answered 502: Something went wrong\n"
    );
    assert_eq!(run.code, Some(0));
}

#[test]
fn only_a_stored_link_to_a_finished_issue_counts() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = crate::sandbox::sandbox(&orbit);
    work(&sandbox, "moira-3");
    assert_eq!(short(&cleanup(&sandbox, &[])), json!([]));

    let link = ["link", "MOIRA-3", "--branch", "moira-3"];
    sandbox.moira_in("home/moira", &link);
    let run = cleanup(&sandbox, &[]);

    let expected = json!([["moira-3", "kept", "unmerged_commits", null]]);
    assert_eq!(short(&run), expected);
    let mismatch = "The Issue is done, but there are commits outside the default branch and no PR";
    assert_eq!(run.json()["worktrees"][0]["mismatches"], json!([mismatch]));
    let run = sandbox.moira_in("home/moira", &["cleanup", "--dry-run"]);
    let expected = format!("moira  moira-3  kept: 1 commit not in main\n  ⚠ {mismatch}\n");
    assert_eq!(run.stdout, expected);

    // What was known before could be wrong by now.
    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    let run = cleanup(&sandbox, &[]);
    assert_eq!(short(&run), json!([]));
    let warning = run.json()["warnings"][0].clone();
    let warning = warning.as_str().unwrap();
    assert!(warning.starts_with("lab (Orbit): "), "{warning}");
    assert_eq!(run.stderr, format!("warning: {warning}\n"));
}

#[test]
fn a_worktree_moira_runs_in_is_kept() {
    let sandbox = sandbox();
    for branch in ["here", "tab"] {
        sandbox.worktree("home/moira", branch);
    }
    fs::create_dir(sandbox.dir("home/moira.here/src")).unwrap();
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let record = ["tab", "record", "tab", "--window", "window:1"];
    sandbox.moira_in("home/moira", &record);
    let run_in = |folder: &str, pane: &str| {
        let output = sandbox
            .command(env!("CARGO_BIN_EXE_moira"))
            .current_dir(sandbox.dir(folder))
            .env("REX_BLOCK", pane)
            .args(["cleanup", "--dry-run", "--json", "here", "tab"])
            .output();
        Run::from(output.unwrap())
    };
    let removed = |branch: &str| json!([branch, "would_remove", "safe_to_remove", "deleted"]);
    let kept = |branch: &str, why: &str| json!([branch, "kept", why, null]);

    let run = run_in("home/moira.here/src", "");
    let expected = json!([kept("here", "moira_runs_here"), removed("tab")]);
    assert_eq!(short(&run), expected);
    assert_eq!(run.json()["worktrees"][1]["tabs"], json!(["window:1"]));

    let inspect = "rex --autostart=false block inspect block:1 --json";
    for (window, tab) in [
        ("window:1", kept("tab", "moira_runs_here")),
        ("window:2", removed("tab")),
    ] {
        let block = json!({"block": {"block_id": "block:1", "window_id": window}});
        sandbox.reply(inspect, &format!("echo '{block}'"));
        let run = run_in("home/moira", "block:1");
        assert_eq!(short(&run), json!([removed("here"), tab]));
    }

    sandbox.reply(inspect, "echo 'no such block' >&2; exit 1");
    let run = run_in("home/moira", "block:1");
    let expected = json!([removed("here"), kept("tab", "tabs_unknown")]);
    assert_eq!(short(&run), expected);

    // Without a server, moira's pane isn't in any Tab.
    sandbox.rex_service("inactive");
    let run = run_in("home/moira", "block:1");
    assert_eq!(short(&run), json!([removed("here"), removed("tab")]));
}

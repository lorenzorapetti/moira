//! `moira cleanup`: which Worktrees are finished, and what happens to them.

use std::fs;

use serde_json::{Value, json};

use crate::forge;
use crate::http::{Github, Orbit};
use crate::sandbox::{Run, Sandbox, close_windows, error, read_panes};
use crate::terminal::Terminal;

/// A sandbox with the repo `home/moira`, whose `main` tracks the one of `home/remote`.
pub fn sandbox() -> Sandbox {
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
pub fn commit_file(sandbox: &Sandbox, folder: &str, name: &str) {
    fs::write(sandbox.dir(folder).join(name), "content\n").unwrap();
    git(sandbox, folder, &["add", name]);
    // With the same subject, a squashed commit could be the very same one.
    sandbox.commit(folder, &format!("{name} in {folder}"));
}

/// Makes a Worktree with a commit of its own.
pub fn work(sandbox: &Sandbox, branch: &str) {
    sandbox.worktree("home/moira", branch);
    commit_file(sandbox, &format!("home/moira.{branch}"), branch);
}

/// Squash-merges the branch that `work` made, on the remote only.
pub fn merge(sandbox: &Sandbox, branch: &str) {
    commit_file(sandbox, "home/remote", branch);
}

/// Gets what `merge` did on the remote.
pub fn fetch(sandbox: &Sandbox) {
    git(sandbox, "home/moira", &["fetch", "--quiet", "local"]);
}

pub fn rev(sandbox: &Sandbox, folder: &str, name: &str) -> String {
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
            "path": sandbox.path("home/moira.merged"),
            "outcome": "would_remove",
            "reason": {"kind": "changes_in_default_branch", "message": "its changes are in main"},
            "branch_outcome": "deleted",
            "head": rev(&sandbox, "home/moira.merged", "HEAD"),
            "tabs": [],
            "programs": [],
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
fn the_unfinished_ones_can_be_included() {
    let sandbox = sandbox();
    for branch in ["dirty", "merged", "unmerged"] {
        work(&sandbox, branch);
    }
    sandbox.worktree("home/moira", "new");
    merge(&sandbox, "merged");
    fs::write(sandbox.dir("home/moira.dirty/notes"), "").unwrap();

    let run = cleanup(&sandbox, &["--include-unfinished"]);

    assert_eq!(
        short(&run),
        json!([
            ["dirty", "kept", "uncommitted_changes", null],
            [
                "merged",
                "would_remove",
                "changes_in_default_branch",
                "deleted"
            ],
            ["new", "would_remove", "safe_to_remove", "deleted"],
            ["unmerged", "kept", "unmerged_commits", null],
        ])
    );
    assert_eq!(run.code, Some(0));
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

/// Removes for real, with these arguments too.
fn remove(sandbox: &Sandbox, args: &[&str]) -> Run {
    let args = [&["cleanup", "--yes", "--json"], args].concat();
    sandbox.moira_in("home/moira", &args)
}

fn has_branch(sandbox: &Sandbox, branch: &str) -> bool {
    !rev(
        sandbox,
        "home/moira",
        &format!("refs/heads/{branch}^{{commit}}"),
    )
    .contains("refs/")
}

#[test]
fn without_a_terminal_it_needs_to_know_whether_to_remove() {
    let sandbox = sandbox();
    work(&sandbox, "merged");
    merge(&sandbox, "merged");
    let message = "nobody can confirm this: use --dry-run to see what would be removed, \
                   or --yes to remove it";

    let run = sandbox.moira_in("home/moira", &["cleanup", "--json"]);
    assert_eq!(error(&run), ("usage".to_owned(), message.to_owned()));
    assert_eq!(run.code, Some(2));
    let run = sandbox.moira_in("home/moira", &["cleanup"]);
    assert_eq!(run.stderr, format!("error: {message}\n"));
    assert_eq!(run.code, Some(2));

    assert!(sandbox.dir("home/moira.merged").exists());
}

#[test]
fn removes_what_is_finished_and_safe_and_keeps_the_rest() {
    let sandbox = sandbox();
    for branch in ["dirty", "gone", "merged", "unmerged"] {
        work(&sandbox, branch);
    }
    for branch in ["dirty", "merged"] {
        merge(&sandbox, branch);
    }
    fs::write(sandbox.dir("home/moira.dirty/notes"), "").unwrap();
    fs::remove_dir_all(sandbox.dir("home/moira.gone")).unwrap();
    let head = rev(&sandbox, "home/moira.merged", "HEAD");

    let run = remove(&sandbox, &[]);

    assert_eq!(
        short(&run),
        json!([
            ["dirty", "kept", "uncommitted_changes", null],
            ["gone", "removed", "folder_gone", "kept"],
            ["merged", "removed", "changes_in_default_branch", "deleted"],
        ])
    );
    // With it, the branch can be made again.
    assert_eq!(run.json()["worktrees"][2]["head"], json!(head));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert!(!sandbox.dir("home/moira.merged").exists());
    assert!(sandbox.dir("home/moira.dirty/notes").exists());
    assert!(sandbox.dir("home/moira.unmerged").exists());
    assert!(!has_branch(&sandbox, "merged"));
    assert!(has_branch(&sandbox, "gone"));
    assert!(sandbox.rex_calls().is_empty());
}

#[test]
fn a_branch_only_its_pr_shows_as_merged_is_deleted_and_abandoned_work_keeps_its_branch() {
    let github = Github::start();
    let sandbox = with_prs(&github);
    prs(&sandbox, &github, ["MERGED", "CLOSED", "OPEN"]);

    let run = remove(&sandbox, &[]);

    let login = json!(["login", "removed", "pr_merged", "deleted"]);
    let rotate = json!(["rotate-keys", "removed", "pr_closed", "kept"]);
    assert_eq!(short(&run), json!([login, rotate]));
    assert!(!has_branch(&sandbox, "login"));
    assert!(has_branch(&sandbox, "rotate-keys"));
}

#[test]
fn a_link_goes_only_with_its_branch() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = crate::sandbox::sandbox(&orbit);
    for branch in ["deleted", "kept"] {
        sandbox.worktree("home/moira", branch);
        let link = ["link", "MOIRA-3", "--branch", branch];
        sandbox.moira_in("home/moira", &link);
    }
    // `wt` can't tell that what is in it was merged.
    commit_file(&sandbox, "home/moira.kept", "kept");
    fs::remove_dir_all(sandbox.dir("home/moira.kept")).unwrap();

    let run = remove(&sandbox, &[]);

    let deleted = json!(["deleted", "removed", "issue_done", "deleted"]);
    let kept = json!(["kept", "removed", "folder_gone", "kept"]);
    assert_eq!(short(&run), json!([deleted, kept]));
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"kept": {"issue": "MOIRA-3"}}})
    );
}

#[test]
fn each_worktree_is_checked_again_just_before_its_removal() {
    let sandbox = sandbox();
    for branch in ["a", "committed", "dirty", "locked"] {
        work(&sandbox, branch);
        merge(&sandbox, branch);
    }
    // Everything changes while the first one is removed.
    let folder = sandbox.path("home");
    let script = format!(
        "\
cd {folder}
git -C moira.committed commit --quiet --allow-empty -m Late
touch moira.dirty/notes
git worktree lock moira.locked 2>/dev/null || git -C moira worktree lock ../moira.locked
"
    );
    fs::write(sandbox.dir("home/late.sh"), script).unwrap();
    user_hook(&sandbox, "pre-remove", &format!("sh {folder}/late.sh"));

    let run = remove(&sandbox, &[]);

    assert_eq!(
        short(&run),
        json!([
            ["a", "removed", "changes_in_default_branch", "deleted"],
            ["committed", "kept", "head_moved", null],
            ["dirty", "kept", "uncommitted_changes", null],
            ["locked", "kept", "locked", null],
        ])
    );
    assert_eq!(run.code, Some(0));
    for branch in ["committed", "dirty", "locked"] {
        assert!(has_branch(&sandbox, branch));
        assert!(sandbox.dir(&format!("home/moira.{branch}")).exists());
    }
}

/// Removes a Worktree behind moira's back.
pub fn remove_with_git(sandbox: &Sandbox, branch: &str) {
    let folder = sandbox.path(&format!("home/moira.{branch}"));
    git(sandbox, "home/moira", &["worktree", "remove", &folder]);
}

/// Writes the user's own hook of this kind, which needs no approval.
pub fn user_hook(sandbox: &Sandbox, kind: &str, command: &str) {
    let folder = sandbox.dir("config/worktrunk");
    fs::create_dir_all(&folder).unwrap();
    let hook = format!("{kind} = {command:?}\n");
    fs::write(folder.join("config.toml"), hook).unwrap();
}

#[test]
fn a_failed_removal_does_not_stop_the_rest() {
    let sandbox = sandbox();
    for branch in ["bad", "good"] {
        work(&sandbox, branch);
        merge(&sandbox, branch);
    }
    user_hook(
        &sandbox,
        "pre-remove",
        "echo called >> ../calls; test {{ branch }} = good",
    );

    let run = remove(&sandbox, &[]);

    assert_eq!(
        short(&run),
        json!([
            ["bad", "failed", "remove_failed", null],
            ["good", "removed", "changes_in_default_branch", "deleted"],
        ])
    );
    assert_eq!(run.code, Some(1));
    assert!(sandbox.dir("home/moira.bad").exists());
    assert!(has_branch(&sandbox, "bad"));
    // It isn't tried again without the hook.
    let calls = fs::read_to_string(sandbox.dir("home/calls")).unwrap();
    assert_eq!(calls, "called\ncalled\n");
}

#[test]
fn a_named_branch_that_is_kept_exits_1() {
    let sandbox = sandbox();
    sandbox.worktree("home/moira", "new");
    work(&sandbox, "unmerged");

    let run = remove(&sandbox, &["new", "unmerged"]);

    let new = json!(["new", "removed", "safe_to_remove", "deleted"]);
    let unmerged = json!(["unmerged", "kept", "unmerged_commits", null]);
    assert_eq!(short(&run), json!([new, unmerged]));
    assert_eq!(run.code, Some(1));
}

/// The hooks of the repo that nobody approved.
pub fn project_hooks(sandbox: &Sandbox) {
    let hooks = "[pre-remove]\nsave = 'echo {{ branch }} >> ../saved'\n";
    sandbox.project_hooks("home/moira", hooks);
    git(sandbox, "home/moira", &["add", ".config"]);
    sandbox.commit("home/moira", "Hooks");
}

#[test]
fn yes_never_approves_the_hooks_of_a_project() {
    let sandbox = sandbox();
    for branch in ["one", "two", "three"] {
        work(&sandbox, branch);
        merge(&sandbox, branch);
    }
    project_hooks(&sandbox);
    let saved = || fs::read_to_string(sandbox.dir("home/saved")).unwrap_or_default();

    let run = remove(&sandbox, &["one"]);
    let kept = json!([["one", "kept", "hooks_need_approval", null]]);
    assert_eq!(short(&run), kept);
    assert_eq!(run.code, Some(1));
    // Nobody named this one.
    assert_eq!(remove(&sandbox, &[]).code, Some(0));
    assert!(sandbox.dir("home/moira.one").exists());

    let run = remove(&sandbox, &["one", "--no-hooks"]);
    let removed = |branch| json!([[branch, "removed", "changes_in_default_branch", "deleted"]]);
    assert_eq!(short(&run), removed("one"));
    assert_eq!(saved(), "");

    let run = remove(&sandbox, &["two", "--approve-hooks"]);
    assert_eq!(short(&run), removed("two"));
    assert_eq!(saved(), "two\n");
}

/// What the dashboard needs to ask about them.
#[test]
fn a_dry_run_has_the_hooks_nobody_approved() {
    let sandbox = sandbox();
    work(&sandbox, "one");
    project_hooks(&sandbox);
    // Without anything to remove, none would run.
    assert_eq!(cleanup(&sandbox, &[]).json()["hooks"], json!([]));

    merge(&sandbox, "one");
    let command = "echo {{ branch }} >> ../saved";
    let hook = json!({"type": "pre-remove", "name": "save", "command": command});
    let mut expected = json!([{
        "project": "moira",
        "project_path": sandbox.path("home/moira"),
        "hooks": [hook],
        "error": null,
    }]);
    assert_eq!(cleanup(&sandbox, &[]).json()["hooks"], expected);
    let run = cleanup(&sandbox, &["--no-hooks"]);
    assert_eq!(run.json()["hooks"], json!([]));

    sandbox.project_hooks("home/moira", "[pre-remove\n");
    let hooks = cleanup(&sandbox, &[]).json()["hooks"].take();
    expected[0]["hooks"] = json!([]);
    expected[0]["error"] = hooks[0]["error"].clone();
    assert_eq!(hooks, expected);
    assert_eq!(hooks[0]["error"]["kind"], "wt_failed");
}

/// Removes a Worktree as the dashboard does: as this dry run had it, with these arguments
/// too.
fn remove_as_checked(sandbox: &Sandbox, checked: &Run, branch: &str, args: &[&str]) -> Run {
    let json = checked.json();
    let mut worktrees = json["worktrees"].as_array().unwrap().iter();
    let entry = worktrees.find(|entry| entry["branch"] == branch).unwrap();
    let project = format!("--project={}", entry["project_path"].as_str().unwrap());
    let at = format!("--checked-at={}", json["checked_at"]);
    let head = format!("--head={}", entry["head"].as_str().unwrap());
    remove(sandbox, &[&[&project, &at, &head, branch], args].concat())
}

#[test]
fn what_was_checked_is_removed_without_fetching_again() {
    let github = Github::start();
    let sandbox = with_prs(&github);
    prs(&sandbox, &github, ["MERGED", "CLOSED", "OPEN"]);
    let checked = cleanup(&sandbox, &[]);
    github.server.take_requests();
    // It isn't fetched either.
    merge(&sandbox, "other");
    let main = rev(&sandbox, "home/moira", "local/main");

    let run = remove_as_checked(&sandbox, &checked, "login", &[]);
    let login = json!([["login", "removed", "pr_merged", "deleted"]]);
    assert_eq!(short(&run), login);
    let run = remove_as_checked(&sandbox, &checked, "rotate-keys", &[]);
    let rotate = json!([["rotate-keys", "removed", "pr_closed", "kept"]]);
    assert_eq!(short(&run), rotate);
    assert!(github.server.take_requests().is_empty());
    assert_eq!(rev(&sandbox, "home/moira", "local/main"), main);
}

#[test]
fn a_commit_after_the_check_keeps_the_worktree() {
    let sandbox = sandbox();
    work(&sandbox, "one");
    merge(&sandbox, "one");
    let checked = cleanup(&sandbox, &[]);
    git(
        &sandbox,
        "home/moira.one",
        &["commit", "--quiet", "--allow-empty", "-m", "Late"],
    );

    let run = remove_as_checked(&sandbox, &checked, "one", &[]);

    assert_eq!(short(&run), json!([["one", "kept", "head_moved", null]]));
    assert!(sandbox.dir("home/moira.one").exists());
}

/// The dashboard names what was there a moment ago.
#[test]
fn a_missing_branch_can_be_left_out() {
    let sandbox = sandbox();
    sandbox.worktree("home/moira", "new");
    let run = cleanup(&sandbox, &["new", "typo"]);
    assert_eq!(run.code, Some(2));

    let run = cleanup(&sandbox, &["--skip-missing", "new", "typo"]);

    let new = json!(["new", "would_remove", "safe_to_remove", "deleted"]);
    assert_eq!(short(&run), json!([new]));
    let warning = "moira: there is no Worktree for typo";
    assert_eq!(run.json()["warnings"], json!([warning]));
}

/// Such as when its PR was merged after the user was told so.
#[test]
fn a_branch_that_was_to_be_kept_stays() {
    let sandbox = sandbox();
    work(&sandbox, "one");
    merge(&sandbox, "one");
    let checked = cleanup(&sandbox, &[]);

    let run = remove_as_checked(&sandbox, &checked, "one", &["--keep-branch"]);

    let removed = json!([["one", "removed", "changes_in_default_branch", "kept"]]);
    assert_eq!(short(&run), removed);
    assert!(has_branch(&sandbox, "one"));
}

#[test]
fn only_the_hooks_the_user_saw_are_run() {
    let sandbox = sandbox();
    for branch in ["one", "two"] {
        work(&sandbox, branch);
        merge(&sandbox, branch);
    }
    project_hooks(&sandbox);
    let checked = cleanup(&sandbox, &[]);
    let seen = format!("--seen-hooks={}", checked.json()["hooks"][0]["hooks"]);

    let run = remove_as_checked(&sandbox, &checked, "one", &[&seen]);
    let removed = json!([["one", "removed", "changes_in_default_branch", "deleted"]]);
    assert_eq!(short(&run), removed);
    let saved = fs::read_to_string(sandbox.dir("home/saved")).unwrap();
    assert_eq!(saved, "one\n");

    let hooks = "[pre-remove]\nsave = 'echo other >> ../saved'\n";
    sandbox.project_hooks("home/moira", hooks);
    let run = remove_as_checked(&sandbox, &checked, "two", &[&seen]);
    let kept = json!([["two", "kept", "hooks_need_approval", null]]);
    assert_eq!(short(&run), kept);

    let run = remove(&sandbox, &["two", "--seen-hooks=nonsense"]);
    assert_eq!(run.code, Some(2));
}

#[test]
fn hooks_that_cannot_be_read_keep_the_worktrees() {
    let sandbox = sandbox();
    work(&sandbox, "one");
    merge(&sandbox, "one");
    sandbox.project_hooks("home/moira", "[pre-remove\n");

    let run = remove(&sandbox, &[]);
    let kept = json!([["one", "kept", "hooks_need_approval", null]]);
    assert_eq!(short(&run), kept);
    let reason = run.json()["worktrees"][0]["reason"]["message"].to_string();
    assert!(reason.contains("can't read the hooks"), "{reason}");
    assert_eq!(run.code, Some(0));

    let shown = Terminal::start(&sandbox, "home/moira", &["cleanup"]).finish();
    assert!(shown.contains("can't read the hooks"), "{shown}");
    assert!(!shown.contains("[y/N]"), "{shown}");
    assert!(sandbox.dir("home/moira.one").exists());
}

#[test]
fn in_a_terminal_it_asks_once_and_removes_only_after_a_yes() {
    let sandbox = sandbox();
    for branch in ["one", "two"] {
        work(&sandbox, branch);
        merge(&sandbox, branch);
    }
    let head =
        |branch: &str| rev(&sandbox, &format!("home/moira.{branch}"), "HEAD")[..7].to_owned();
    let (one, two) = (head("one"), head("two"));
    let plan = "\
moira  one  would be removed with its branch: its changes are in main
moira  two  would be removed with its branch: its changes are in main
";

    let mut terminal = Terminal::start(&sandbox, "home/moira", &["cleanup"]);
    terminal.answer("Remove 2 Worktrees?", "\n");
    let shown = terminal.finish();
    assert_eq!(
        shown,
        format!("{plan}Remove 2 Worktrees? [y/N] \nNothing was removed\n")
    );
    assert!(sandbox.dir("home/moira.one").exists());

    let mut terminal = Terminal::start(&sandbox, "home/moira", &["cleanup"]);
    terminal.answer("Remove 2 Worktrees?", "y\n");
    let shown = terminal.finish();
    let report = format!(
        "\
moira  one  removed with its branch, which was at {one}: its changes are in main
moira  two  removed with its branch, which was at {two}: its changes are in main
"
    );
    assert_eq!(
        shown,
        format!("{plan}Remove 2 Worktrees? [y/N] y\n{report}")
    );
    assert!(!sandbox.dir("home/moira.one").exists());
}

#[test]
fn in_a_terminal_it_asks_about_the_hooks_of_each_project() {
    const PROMPT: &str = "Run them, skip every hook, or keep the Worktrees of moira? [r/s/K] ";
    let sandbox = sandbox();
    for branch in ["one", "two"] {
        work(&sandbox, branch);
        merge(&sandbox, branch);
    }
    project_hooks(&sandbox);
    let saved = || fs::read_to_string(sandbox.dir("home/saved")).unwrap_or_default();

    let mut terminal = Terminal::start(&sandbox, "home/moira", &["cleanup"]);
    terminal.answer_to(PROMPT, "\n");
    let shown = terminal.finish();
    let hook = "  pre-remove save: echo {{ branch }} >> ../saved\n";
    assert!(shown.contains(hook), "{shown}");
    // Nothing is left to confirm.
    assert!(!shown.contains("[y/N]"), "{shown}");
    assert!(sandbox.dir("home/moira.one").exists());

    let mut terminal = Terminal::start(&sandbox, "home/moira", &["cleanup", "one"]);
    terminal.answer_to(PROMPT, "s\n");
    terminal.answer("Remove 1 Worktree?", "y\n");
    terminal.finish();
    assert!(!sandbox.dir("home/moira.one").exists());
    assert_eq!(saved(), "");

    // `--yes` only answers the other question.
    let mut terminal = Terminal::start(&sandbox, "home/moira", &["cleanup", "--yes"]);
    terminal.answer_to(PROMPT, "r\n");
    terminal.finish();
    assert!(!sandbox.dir("home/moira.two").exists());
    assert_eq!(saved(), "two\n");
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
pub fn with_prs(github: &Github) -> Sandbox {
    let sandbox = forge::sandbox(github);
    add_remote(&sandbox);
    for branch in ["login", "rotate-keys", "unpushed"] {
        let folder = format!("home/moira.{branch}");
        commit_file(&sandbox, &folder, branch);
        // `wt` lists the newest commit first, and GitHub answers in the same order.
        // Commits of the same time are in that of the alphabet.
        let amended = sandbox
            .command("git")
            .current_dir(sandbox.dir(&folder))
            .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
            .args(["commit", "--quiet", "--amend", "--no-edit"])
            .status();
        assert!(amended.unwrap().success());
    }
    sandbox
}

/// GitHub has a PR in this state for each branch, with its last commit.
pub fn prs(sandbox: &Sandbox, github: &Github, states: [&str; 3]) {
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

    let head = rev(&sandbox, "home/moira.rotate-keys", "HEAD");
    let run = sandbox.moira_in("home/moira", &["cleanup", "--yes", "rotate-keys"]);
    let removed = format!(
        "moira  rotate-keys  removed, but its branch is kept, at {}: PR #51 was closed without merging\n",
        &head[..7]
    );
    assert_eq!(run.stdout, removed);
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

    sandbox.rex_panes(&["window:1"], &[]);
    let run = run_in("home/moira.here/src", "");
    let expected = json!([kept("here", "moira_runs_here"), removed("tab")]);
    assert_eq!(short(&run), expected);
    assert_eq!(run.json()["worktrees"][1]["tabs"], json!(["window:1"]));

    // The one it runs in can be anywhere.
    let panes = json!([{"block_id": "block:1", "folder": "/"}]);
    sandbox.rex_panes(&["window:1"], &[("window:1", panes)]);
    for (pane, tab) in [
        ("block:1", kept("tab", "moira_runs_here")),
        ("block:2", removed("tab")),
    ] {
        let run = run_in("home/moira", pane);
        assert_eq!(short(&run), json!([removed("here"), tab]));
    }

    sandbox.reply(&read_panes(&["window:1"]), "echo 'boom' >&2; exit 1");
    let run = run_in("home/moira", "block:1");
    let expected = json!([removed("here"), kept("tab", "tabs_unknown")]);
    assert_eq!(short(&run), expected);

    // Without a server, moira's pane isn't in any Tab.
    sandbox.rex_service("inactive");
    let run = run_in("home/moira", "block:1");
    assert_eq!(short(&run), json!([removed("here"), removed("tab")]));
}

/// A sandbox with a merged Worktree for each branch, whose Tabs are these windows.
pub fn with_tabs(tabs: &[(&str, &[&str])]) -> Sandbox {
    let sandbox = sandbox();
    sandbox.rex_service("active");
    for (branch, windows) in tabs {
        work(&sandbox, branch);
        merge(&sandbox, branch);
        for (index, window) in windows.iter().enumerate() {
            let known = windows[..index].iter().map(|id| (*id, Some("session:a")));
            let ids: Vec<_> = [(*window, Some("session:a"))]
                .into_iter()
                .chain(known)
                .collect();
            sandbox.rex_finds(&ids);
            let record = ["tab", "record", branch, "--window", window];
            assert_eq!(sandbox.moira_in("home/moira", &record).code, Some(0));
        }
    }
    sandbox
}

/// A pane with a shell in this folder.
fn shell_in(sandbox: &Sandbox, folder: &str) -> Value {
    json!({"block_id": "block:1", "folder": sandbox.path(folder)})
}

fn agent(sandbox: &Sandbox, state: &str) -> Value {
    let agents = json!([{"app": "claude", "state": state}]);
    json!([{"block_id": "block:1", "folder": sandbox.path("home/moira.a"), "agents": agents}])
}

#[test]
fn an_agent_that_works_or_waits_keeps_the_worktree() {
    let sandbox = with_tabs(&[("a", &["window:1", "window:2"])]);
    let windows = ["window:1", "window:2"];
    let quiet = json!([shell_in(&sandbox, "home/moira.a")]);
    for (state, message) in [
        ("working", "claude is working in its Tab"),
        ("blocked", "claude waits for you in its Tab"),
    ] {
        let open = [
            ("window:1", quiet.clone()),
            ("window:2", agent(&sandbox, state)),
        ];
        sandbox.rex_panes(&windows, &open);
        let run = remove(&sandbox, &[]);
        assert_eq!(short(&run), json!([["a", "kept", "agent_active", null]]));
        assert_eq!(run.json()["worktrees"][0]["reason"]["message"], message);
    }
    assert!(sandbox.dir("home/moira.a").exists());

    // Rex can add states, which count as idle.
    for state in ["idle", "done", "new"] {
        sandbox.rex_panes(&windows, &[("window:2", agent(&sandbox, state))]);
        let run = cleanup(&sandbox, &[]);
        let programs = json!([format!("claude ({state})")]);
        assert_eq!(run.json()["worktrees"][0]["programs"], programs);
    }
}

#[test]
fn an_agent_that_starts_after_the_plan_keeps_the_worktree() {
    let sandbox = with_tabs(&[("a", &["window:1"])]);
    let tabs =
        |state| json!({"tabs": [{"window_id": "window:1", "panes": agent(&sandbox, state)}]});
    let seen = sandbox.path("seen");
    let script = format!(
        "if [ -e {seen} ]; then echo '{}'; else touch {seen}; echo '{}'; fi",
        tabs("working"),
        tabs("idle")
    );
    sandbox.reply(&read_panes(&["window:1"]), &script);

    let run = remove(&sandbox, &[]);

    assert_eq!(short(&run), json!([["a", "kept", "agent_active", null]]));
    assert!(sandbox.dir("home/moira.a").exists());
}

#[test]
fn a_commit_made_while_rex_answers_keeps_the_worktree() {
    let sandbox = with_tabs(&[("a", &["window:1"])]);
    let folder = sandbox.path("home/moira.a");
    // The second time is the last look before the removal.
    let seen = sandbox.path("seen");
    let commit = format!("git -C {folder} commit --quiet --allow-empty -m Late");
    let script = format!("if [ -e {seen} ]; then {commit}; else touch {seen}; fi; echo '{{}}'");
    sandbox.reply(&read_panes(&["window:1"]), &script);

    let run = remove(&sandbox, &[]);

    assert_eq!(short(&run), json!([["a", "kept", "head_moved", null]]));
    assert!(sandbox.dir("home/moira.a").exists());
}

#[test]
fn a_tab_that_gets_a_pane_elsewhere_during_the_removal_stays_open() {
    let sandbox = with_tabs(&[("a", &["window:1"])]);
    let inside = shell_in(&sandbox, "home/moira.a");
    let tabs = |panes: Value| json!({"tabs": [{"window_id": "window:1", "panes": panes}]});
    let script = format!(
        "if [ -e {} ]; then echo '{}'; else echo '{}'; fi",
        sandbox.path("home/moira.a"),
        tabs(json!([inside])),
        tabs(json!([inside, shell_in(&sandbox, "home/moira")]))
    );
    sandbox.reply(&read_panes(&["window:1"]), &script);

    let run = remove(&sandbox, &[]);

    let folder = sandbox.path("home/moira");
    let stays = format!("window:1 stays open: it also has a pane in {folder}");
    assert_eq!(run.json()["worktrees"][0]["warnings"], json!([stays]));
}

#[test]
fn a_worktree_made_again_while_its_old_tabs_close_keeps_its_link() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = crate::sandbox::sandbox(&orbit);
    sandbox.worktree("home/moira", "a");
    sandbox.moira_in("home/moira", &["link", "MOIRA-3", "--branch", "a"]);
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let record = ["tab", "record", "a", "--window", "window:1"];
    assert_eq!(sandbox.moira_in("home/moira", &record).code, Some(0));
    sandbox.rex_panes(&["window:1"], &[("window:1", json!([]))]);
    // The Tab is still recorded, in case moira is stopped before it is closed.
    let script = format!(
        "grep -q window:1 {} && git -C {} worktree add --quiet -b a ../moira.a && echo '{{}}'",
        sandbox.path("state/moira/state.json"),
        sandbox.path("home/moira"),
    );
    sandbox.reply(&close_windows(&["window:1"]), &script);

    let run = remove(&sandbox, &[]);

    let removed = json!([["a", "removed", "issue_done", "deleted"]]);
    assert_eq!(short(&run), removed);
    assert_eq!(run.stderr, "");
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"a": {"issue": "MOIRA-3"}}})
    );
}

#[test]
fn a_removed_worktree_is_no_longer_listed_when_wt_fails() {
    let mut sandbox = sandbox();
    for branch in ["a", "b"] {
        work(&sandbox, branch);
    }
    merge(&sandbox, "a");
    sandbox.moira_in("home/moira", &["list"]);
    let removed = json!([["a", "removed", "changes_in_default_branch", "deleted"]]);
    assert_eq!(short(&remove(&sandbox, &[])), removed);

    sandbox.stub_wt_list("echo broken >&2; exit 1");
    let run = sandbox.moira_in("home/moira", &["list"]);

    assert!(run.stdout.contains(" b "), "{run:?}");
    assert!(!run.stdout.contains(" a "), "{run:?}");
}

#[test]
fn closes_the_tabs_except_one_with_a_pane_outside_the_worktree() {
    let sandbox = with_tabs(&[("a", &["window:1", "window:2", "window:3"])]);
    let inside = shell_in(&sandbox, "home/moira.a");
    let open = [
        ("window:1", json!([inside])),
        (
            "window:2",
            json!([inside, shell_in(&sandbox, "home/moira")]),
        ),
    ];
    let windows = ["window:1", "window:2", "window:3"];
    sandbox.rex_panes(&windows, &open);
    // It is still there when they close if something else went wrong.
    let folder = sandbox.path("home/moira.a");
    let close = format!("test ! -e {folder} && echo '{{}}'");
    sandbox.reply(&close_windows(&["window:1"]), &close);

    let run = remove(&sandbox, &[]);

    let removed = json!([["a", "removed", "changes_in_default_branch", "deleted"]]);
    assert_eq!(short(&run), removed);
    let folder = sandbox.path("home/moira");
    let stays = format!("window:2 stays open: it also has a pane in {folder}");
    assert_eq!(run.json()["worktrees"][0]["warnings"], json!([stays]));
    assert_eq!(run.json()["worktrees"][0]["tabs"], json!(windows));
    assert_eq!(run.stderr, format!("warning: moira: a: {stays}\n"));
    assert_eq!(run.code, Some(0));
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_tab_that_cannot_be_closed_is_only_a_warning() {
    let sandbox = with_tabs(&[("a", &["window:1"]), ("b", &["window:2"])]);
    let panes = json!([{"block_id": "block:1", "program": "nvim"}]);
    sandbox.rex_panes(
        &["window:1", "window:2"],
        &[("window:1", panes.clone()), ("window:2", panes.clone())],
    );
    for window in ["window:1", "window:2"] {
        sandbox.rex_panes(&[window], &[(window, panes.clone())]);
    }
    let failed = json!({"failed": [{"window_id": "window:1", "reason": "boom"}]});
    sandbox.reply(&close_windows(&["window:1"]), &format!("echo '{failed}'"));
    sandbox.reply(
        &close_windows(&["window:2"]),
        "echo 'Error: bang' >&2; exit 1",
    );

    let run = remove(&sandbox, &[]);

    let json = run.json();
    let warnings = |index: usize| json["worktrees"][index]["warnings"].to_string();
    assert_eq!(warnings(0), r#"["can't close window:1: boom"]"#);
    assert!(warnings(1).contains("can't close window:2: "), "{json}");
    assert!(warnings(1).contains("bang"), "{json}");
    // So nvim still runs.
    for entry in json["worktrees"].as_array().unwrap() {
        assert_eq!(entry["programs"], json!([]));
    }
    assert_eq!(run.code, Some(0));
    assert!(!sandbox.dir("home/moira.b").exists());
}

#[test]
fn without_rex_the_records_stay_until_it_runs_again() {
    let sandbox = with_tabs(&[("a", &["window:1"])]);
    let state = sandbox.state_of("home/moira");
    sandbox.rex_service("inactive");

    let run = remove(&sandbox, &[]);

    let removed = json!([["a", "removed", "changes_in_default_branch", "deleted"]]);
    assert_eq!(short(&run), removed);
    assert_eq!(run.stderr, "");
    assert_eq!(sandbox.state_of("home/moira"), state);
}

#[test]
fn a_rex_that_stops_before_the_tabs_are_closed_leaves_their_records() {
    let sandbox = with_tabs(&[("a", &["window:1"])]);
    let state = sandbox.state_of("home/moira");
    let panes = json!([{"block_id": "block:1", "program": "nvim"}]);
    sandbox.rex_panes(&["window:1"], &[("window:1", panes)]);
    sandbox.reply(&close_windows(&["window:1"]), "exit 4");

    let run = remove(&sandbox, &[]);

    let removed = json!([["a", "removed", "changes_in_default_branch", "deleted"]]);
    assert_eq!(short(&run), removed);
    assert_eq!(run.json()["worktrees"][0]["programs"], json!([]));
    assert_eq!(run.stderr, "");
    assert_eq!(sandbox.state_of("home/moira"), state);
}

#[test]
fn a_rex_that_cannot_tell_keeps_only_worktrees_with_tabs() {
    let sandbox = with_tabs(&[("a", &["window:1"]), ("b", &[])]);
    sandbox.reply(&read_panes(&["window:1"]), "echo boom >&2; exit 1");

    let run = remove(&sandbox, &[]);

    let kept = json!(["a", "kept", "tabs_unknown", null]);
    let removed = json!(["b", "removed", "changes_in_default_branch", "deleted"]);
    assert_eq!(short(&run), json!([kept, removed]));
}

#[test]
fn the_plan_names_the_programs_that_would_end() {
    let sandbox = with_tabs(&[("a", &["window:1", "window:2"])]);
    let folder = sandbox.path("home/moira.a");
    let agents = json!([{"app": "claude", "state": "idle"}]);
    let panes = json!([
        {"block_id": "block:1", "folder": folder, "program": "nvim"},
        {"block_id": "block:2", "folder": folder, "agents": agents},
    ]);
    // This one stays open.
    let other = json!([{"block_id": "block:3", "is_elsewhere": true, "program": "htop"}]);
    let windows = ["window:1", "window:2"];
    sandbox.rex_panes(&windows, &[("window:1", panes), ("window:2", other)]);

    let run = sandbox.moira_in("home/moira", &["cleanup", "--dry-run"]);

    let programs = "  running in its Tabs, which are closed: nvim, claude (idle)\n";
    assert!(run.stdout.ends_with(programs), "{run:?}");

    // Without a question, this is the only time they are named.
    sandbox.reply(&close_windows(&["window:1"]), "echo '{}'");
    let run = sandbox.moira_in("home/moira", &["cleanup", "--yes"]);
    let programs = "  closed with its Tabs: nvim, claude (idle)\n";
    assert!(run.stdout.ends_with(programs), "{run:?}");
}

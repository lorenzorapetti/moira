//! Cleanup in the dashboard: selecting Worktrees, the questions and the report.

use std::fs;

use serde_json::json;

use crate::cleanup::{
    commit_file, fetch, merge, project_hooks, prs, remove_with_git, rev, sandbox, user_hook,
    with_prs, with_tabs, work,
};
use crate::dashboard::{Block, Screen, color, no_sessions};
use crate::http::{Github, Orbit};
use crate::sandbox::{Sandbox, close_windows, refresh};

/// A sandbox where these Worktrees are merged.
fn merged(branches: &[&str]) -> Sandbox {
    let sandbox = sandbox();
    for branch in branches {
        work(&sandbox, branch);
        merge(&sandbox, branch);
    }
    sandbox
}

fn exists(sandbox: &Sandbox, branch: &str) -> bool {
    sandbox.dir(&format!("home/moira.{branch}")).exists()
}

#[test]
fn it_asks_once_and_the_report_stays() {
    let sandbox = with_tabs(&[("login", &["window:1"]), ("search", &[])]);
    fs::write(sandbox.dir("home/moira.search/notes"), "").unwrap();
    let folder = sandbox.path("home/moira.login");
    let agents = json!([{"app": "claude", "state": "idle"}]);
    let panes = json!([
        {"block_id": "block:1", "folder": folder, "program": "nvim"},
        {"block_id": "block:2", "folder": folder, "agents": agents},
    ]);
    sandbox.rex_panes(&["window:1"], &[("window:1", panes)]);
    sandbox.reply(&close_windows(&["window:1"]), "echo '{}'");
    let head = rev(&sandbox, "home/moira.login", "HEAD")[..7].to_owned();
    let mut block = Block::inbox(&sandbox);
    block.size(90, 16);

    // Without a selection, it is about all that is finished.
    assert!(block.key("c").has("Looking for finished Worktrees…"));
    let screen = block.until_it_has("Remove 1 Worktree?");
    insta::assert_snapshot!("the_confirmation", screen.text());
    // Other keys do nothing.
    block.key("enter");
    assert!(block.key("x").has("Remove 1 Worktree?"));
    // And neither do the actions of the dashboard, from the palette.
    assert!(block.action("close").has("Remove 1 Worktree?"));
    assert!(!block.action("help").has("Pull request"));
    assert!(!block.key("esc").has("Remove 1 Worktree?"));
    assert!(exists(&sandbox, "login"));

    block.key("c");
    block.until_it_has("Remove 1 Worktree?");
    assert!(block.key("y").has("Removing 1 of 1"));
    let screen = block.until_it_has("Removed 1, kept 1");
    let text = screen.text().replace(&head, "1a2b3c4");
    insta::assert_snapshot!("the_report", text);
    assert!(!exists(&sandbox, "login") && exists(&sandbox, "search"));

    // It stays until the user closes it.
    assert!(block.wait(60.0).has("Removed 1, kept 1"));
    let screen = block.key("esc");
    assert!(
        screen.has("search") && !screen.has("login"),
        "{}",
        screen.text()
    );
}

#[test]
fn only_the_selected_worktrees_are_removed() {
    let sandbox = merged(&["one", "two"]);
    // This one isn't finished, but nothing would be lost.
    sandbox.worktree("home/moira", "new");
    let mut block = Block::inbox(&sandbox);
    block.size(110, 24);
    for branch in ["new", "one"] {
        block.select(branch);
        block.key(" ");
    }
    let screen = block.screen();
    assert!(screen.has("2 selected"), "{}", screen.text());
    assert!(screen.has("✓one"), "{}", screen.text());
    assert!(block.key(" ").has("1 selected"));
    assert!(block.key(" ").has("2 selected"));
    for view in ["board", "rail", "cleanup"] {
        let screen = block.key("tab");
        assert!(screen.has("2 selected"), "{view}: {}", screen.text());
    }
    block.key("tab");

    block.key("c");
    let screen = block.until_it_has("Remove 2 Worktrees?");
    assert!(!screen.has("two"), "{}", screen.text());
    // The selection stays for another try.
    assert!(block.key("n").has("2 selected"));
    block.key("c");
    block.until_it_has("Remove 2 Worktrees?");
    block.key("y");
    block.until_it_has("Removed 2");
    assert!(!block.key("esc").has("selected"));
    assert!(!exists(&sandbox, "one") && !exists(&sandbox, "new"));
    assert!(exists(&sandbox, "two"));
}

/// The titles of the groups with the branches in them.
fn safety(screen: &Screen) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for line in screen.text().lines().skip(1) {
        if let Some(title) = line.strip_prefix(" ● ") {
            let title = title.split_once("  ").unwrap().0;
            groups.push((title.to_owned(), Vec::new()));
        } else if let Some((_, branches)) = groups.last_mut() {
            let text = line.trim_start_matches(['▌', ' ']);
            if !text.is_empty() && !text.contains(" · ") && !text.contains("␣ select") {
                branches.push(text.to_owned());
            }
        }
    }
    groups
}

fn group(title: &str, branches: &[&str]) -> (String, Vec<String>) {
    let branches = branches.iter().map(|branch| (*branch).to_owned());
    (title.to_owned(), branches.collect())
}

#[test]
fn a_view_has_every_worktree_by_whether_it_is_safe_to_remove() {
    let sandbox = with_tabs(&[("agent", &["window:1"])]);
    for branch in ["dirty", "locked", "merged", "unmerged"] {
        work(&sandbox, branch);
    }
    sandbox.worktree("home/moira", "new");
    merge(&sandbox, "merged");
    fetch(&sandbox);
    fs::write(sandbox.dir("home/moira.dirty/notes"), "").unwrap();
    let lock = ["worktree", "lock", "../moira.locked"];
    sandbox.run_in("home/moira", "git", &lock);
    let folder = sandbox.path("home/moira.agent");
    let agents = json!([{"app": "claude", "state": "working"}]);
    let panes = json!([{"block_id": "block:1", "folder": folder, "agents": agents}]);
    sandbox.rex_panes(&["window:1"], &[("window:1", panes)]);

    let mut block = Block::open(&sandbox, &json!({"view": "cleanup"}), &no_sessions());
    let screen = block.size(90, 24);
    assert_eq!(
        safety(&screen),
        [
            group("Finished and safe to remove", &["merged"]),
            group("Safe to remove, but not finished", &["new"]),
            group("Uncommitted work", &["dirty"]),
            group("Unmerged commits", &["unmerged"]),
            group("In use", &["agent"]),
            group("Can't be removed", &["locked"]),
        ],
        "{}",
        screen.text()
    );
    insta::assert_snapshot!("the_cleanup_view", screen.text());

    // The filter goes by the reasons that show here.
    block.key("/");
    for key in ["1", " ", "c", "o", "m", "m", "i", "t", "enter"] {
        block.key(key);
    }
    let screen = block.screen();
    assert_eq!(safety(&screen), [group("Unmerged commits", &["unmerged"])]);
    block.key("esc");

    // It follows what changes.
    fs::remove_file(sandbox.dir("home/moira.dirty/notes")).unwrap();
    block.wait(30.0);
    block.until(|screen| !screen.has("Uncommitted work"));

    block.select("new");
    block.key(" ");
    block.key("c");
    block.until_it_has("Remove 1 Worktree?");
    block.key("y");
    block.until_it_has("Removed 1");
    assert!(!block.key("esc").has("Safe to remove, but not finished"));
    assert!(!exists(&sandbox, "new"));
}

#[test]
fn the_cleanup_view_says_why_it_could_not_check() {
    let mut sandbox = merged(&["one"]);
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.stub_wt_list("echo broken >&2; exit 1");
    let mut block = Block::open(&sandbox, &json!({"view": "cleanup"}), &no_sessions());
    let screen = block.size(110, 24);
    assert_eq!(safety(&screen)[0].0, "Couldn't be checked");
    assert!(
        screen.has("moira · ") && screen.has("broken"),
        "{}",
        screen.text()
    );
}

#[test]
fn x_selects_what_is_finished() {
    let sandbox = merged(&["one", "two"]);
    fetch(&sandbox);
    sandbox.worktree("home/moira", "new");
    let mut block = Block::inbox(&sandbox);
    block.size(110, 24);
    assert!(block.key("x").has("Looking for finished Worktrees…"));
    let screen = block.until_it_has("2 Worktrees are finished: c cleans them up");
    assert!(screen.has("2 selected"));
    assert!(screen.has("✓one") && screen.has("✓two") && !screen.has("✓new"));
    assert!(!block.key("esc").has("selected"));

    // Also those that a filter hides.
    block.key("/");
    for key in ["t", "w", "o", "enter"] {
        block.key(key);
    }
    block.key("x");
    let screen = block.until_it_has("2 Worktrees are finished: c cleans them up");
    assert!(screen.has("2 selected"));
    // The filter goes first.
    assert!(block.key("esc").has("2 selected"));
    assert!(!block.key("esc").has("selected"));
}

/// Otherwise its answer could select what is being removed.
#[test]
fn c_waits_until_x_has_its_answer() {
    let sandbox = merged(&["one", "two"]);
    fetch(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(110, 24);
    block.select("one");
    block.key(" ");
    block.key("x");
    let screen = block.key("c");
    assert!(
        screen.has("Looking for finished Worktrees…") && screen.has("1 selected"),
        "{}",
        screen.text()
    );
    let screen = block.until_it_has("2 Worktrees are finished: c cleans them up");
    assert!(screen.has("2 selected"));
    block.key("c");
    block.until_it_has("Remove 2 Worktrees?");
}

#[test]
fn esc_takes_back_x_before_its_answer() {
    let sandbox = merged(&["one"]);
    fetch(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(110, 24);
    block.key("x");
    assert!(!block.key("esc").has("Looking for finished Worktrees…"));
    // Long enough for the answer, which nobody waits for any more.
    std::thread::sleep(std::time::Duration::from_secs(3));
    let screen = block.wait(1.0);
    assert!(!screen.has("selected"), "{}", screen.text());
    assert!(!screen.has("finished: c cleans"), "{}", screen.text());
}

/// Only opening cleanup does.
#[test]
fn x_fetches_nothing() {
    let github = Github::start();
    let sandbox = with_prs(&github);
    prs(&sandbox, &github, ["MERGED", "CLOSED", "OPEN"]);
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(110, 24);
    // A git fetch would say that it can't.
    fs::remove_dir_all(sandbox.dir("home/remote")).unwrap();
    github.server.take_requests();
    block.key("x");
    let screen = block.until_it_has("2 Worktrees are finished: c cleans them up");
    assert!(screen.has("2 selected") && !screen.has("⚠ moira:"));
    assert!(github.server.take_requests().is_empty());
}

/// Selecting it would skip the question whether it is finished.
#[test]
fn x_leaves_out_what_only_looks_finished() {
    let github = Github::start();
    let sandbox = with_prs(&github);
    merge(&sandbox, "login");
    fetch(&sandbox);
    github.answers("PullRequests", &json!({}));
    let mut block = Block::inbox(&sandbox);
    block.size(110, 24);
    block.key("x");
    let screen = block.until_it_has("No Worktree is finished");
    assert!(
        screen.has("⚠ login: ") && screen.has("its PR couldn't be checked"),
        "{}",
        screen.text()
    );
    assert!(!screen.has("selected"));
}

#[test]
fn an_issue_without_a_worktree_cannot_be_selected() {
    let orbit = Orbit::start();
    let sandbox = crate::sandbox::sandbox(&orbit);
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(90, 24);
    block.select("Write the guide");
    let screen = block.key(" ");
    assert!(screen.has("MOIRA-9 has no Worktree to clean up"));
    assert!(!screen.has("selected"));
    block.key("c");
    block.until_it_has("No Worktree is finished");
}

#[test]
fn the_hooks_are_asked_about_once_for_each_project() {
    let sandbox = merged(&["one", "two"]);
    project_hooks(&sandbox);
    // Another Project with the same hooks.
    sandbox.repo("home/other");
    sandbox.project_hooks(
        "home/other",
        "[pre-remove]\nsave = 'echo other >> ../saved'\n",
    );
    sandbox.moira_in("home/other", &["list"]);
    work_in_other(&sandbox);
    let saved = || fs::read_to_string(sandbox.dir("home/saved")).unwrap_or_default();
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);

    block.key("c");
    let screen = block.until_it_has("Run the hooks of moira?");
    // Another Project can have the same name.
    assert!(screen.has(&sandbox.path("home/moira")), "{}", screen.text());
    assert!(screen.has("pre-remove save") && screen.has("echo {{ branch }} >> ../saved"));
    assert!(block.key("K").has("Run the hooks of other?"));
    let screen = block.key("s");
    assert!(screen.has("Remove 1 Worktree?"), "{}", screen.text());
    assert!(screen.has("kept: its Project has hooks nobody approved"));
    block.key("y");
    block.until_it_has("Removed 1, kept 2");
    assert_eq!(saved(), "");
    block.key("esc");

    block.key("c");
    block.until_it_has("Run the hooks of moira?");
    assert!(block.key("r").has("Remove 2 Worktrees?"));
    block.key("y");
    block.until_it_has("Removed 2");
    assert_eq!(saved(), "one\ntwo\n");
}

/// Makes a Worktree of `home/other` whose folder is gone, so that it is finished.
fn work_in_other(sandbox: &Sandbox) {
    sandbox.worktree("home/other", "gone");
    fs::remove_dir_all(sandbox.dir("home/other.gone")).unwrap();
}

#[test]
fn esc_during_a_run_stops_after_the_current_worktree() {
    let sandbox = merged(&["one", "two"]);
    let go = sandbox.path("go");
    let hook = format!("until [ -e {go} ]; do sleep 0.01; done");
    user_hook(&sandbox, "pre-remove", &hook);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    block.until_it_has("Remove 2 Worktrees?");
    block.key("y");
    // Leaving would end it too.
    let screen = block.key("q");
    assert!(
        screen.has("Removing 1 of 2, and then it stops"),
        "{}",
        screen.text()
    );
    assert!(block.key("esc").has("Removing 1 of 2, and then it stops"));
    assert!(exists(&sandbox, "one"));

    fs::write(sandbox.dir("go"), "").unwrap();
    let screen = block.until_it_has("Removed 1, kept 1");
    assert!(
        screen.has("kept: you stopped before it"),
        "{}",
        screen.text()
    );
    assert!(!exists(&sandbox, "one") && exists(&sandbox, "two"));
}

/// The next one would start while it still runs.
#[test]
fn a_removal_can_take_as_long_as_it_needs() {
    let sandbox = merged(&["one", "two"]);
    let go = sandbox.path("go");
    let hook = format!("until [ -e {go} ]; do sleep 0.01; done");
    user_hook(&sandbox, "pre-remove", &hook);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    block.until_it_has("Remove 2 Worktrees?");
    block.key("y");
    let screen = block.wait(3600.0);
    assert!(screen.has("Removing 1 of 2"), "{}", screen.text());
    fs::write(sandbox.dir("go"), "").unwrap();
    block.until_it_has("Removed 2");
}

#[test]
fn a_selected_worktree_that_is_gone_does_not_hold_up_the_others() {
    let sandbox = merged(&["one", "two", "three"]);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    for branch in ["one", "two"] {
        block.select(branch);
        block.key(" ");
    }
    remove_with_git(&sandbox, "one");
    block.key("c");
    let screen = block.until_it_has("Remove 1 Worktree?");
    assert!(
        screen.has("⚠ moira: there is no Worktree for one"),
        "{}",
        screen.text()
    );
    assert!(screen.has("two") && !screen.has("three"));

    // It can also go after the question.
    remove_with_git(&sandbox, "two");
    block.key("y");
    let screen = block.until_it_has("Removed 0, kept 1");
    assert!(
        screen.has("kept: it isn't there any more"),
        "{}",
        screen.text()
    );
}

/// Otherwise `c` would be about all that is finished without a word.
#[test]
fn it_says_when_a_selected_worktree_is_gone() {
    let sandbox = merged(&["one", "two"]);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.select("one");
    assert!(block.key(" ").has("1 selected"));
    remove_with_git(&sandbox, "one");
    let screen = block.until_it_has("one is gone, so it isn't selected any more");
    assert!(!screen.has("1 selected"));
}

#[test]
fn the_report_has_what_disagrees() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = crate::sandbox::sandbox(&orbit);
    work(&sandbox, "moira-3");
    let link = ["link", "MOIRA-3", "--branch", "moira-3"];
    sandbox.moira_in("home/moira", &link);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    let screen = block.until_it_has("Nothing can be removed");
    assert!(
        screen.has("kept: 1 commit not in main") && screen.has("⚠ The Issue is done, but there"),
        "{}",
        screen.text()
    );
}

#[test]
fn a_failure_does_not_stop_the_rest() {
    let sandbox = merged(&["bad", "good"]);
    user_hook(&sandbox, "pre-remove", "test {{ branch }} = good");
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    block.until_it_has("Remove 2 Worktrees?");
    block.key("y");
    let screen = block.until_it_has("Removed 1, 1 failed");
    assert_eq!(color(screen.style("not removed: ")), "red");
    assert!(exists(&sandbox, "bad") && !exists(&sandbox, "good"));
}

#[test]
fn what_changed_after_the_question_is_kept() {
    let sandbox = merged(&["one", "two"]);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    block.until_it_has("Remove 2 Worktrees?");
    commit_file(&sandbox, "home/moira.one", "late");
    block.key("y");
    let screen = block.until_it_has("Removed 1, kept 1");
    assert!(screen.has("kept: its last commit changed since moira checked it"));
    assert!(exists(&sandbox, "one"));
}

/// Only the removed Worktrees change, so nothing is asked again.
#[test]
fn nothing_is_fetched_after_the_check() {
    let github = Github::start();
    let sandbox = with_prs(&github);
    prs(&sandbox, &github, ["MERGED", "CLOSED", "OPEN"]);
    refresh(&sandbox);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    let screen = block.until_it_has("Remove 2 Worktrees?");
    assert!(screen.has("remove it, but keep its branch: PR #51 was closed without merging"));
    github.server.take_requests();
    block.key("y");
    let screen = block.until_it_has("Removed 2");
    assert!(screen.has("removed, but its branch is kept, at "));
    block.key("esc");
    let screen = block.wait(2.0);
    assert!(!screen.has("rotate-keys"), "{}", screen.text());
    assert!(github.server.take_requests().is_empty());
}

/// Closing its Tab would end the dashboard midway.
#[test]
fn the_worktree_with_the_dashboard_in_its_tab_is_kept() {
    let sandbox = with_tabs(&[("one", &["window:1"])]);
    let panes = json!([{"block_id": "block:dashboard", "is_elsewhere": true}]);
    sandbox.rex_panes(&["window:1"], &[("window:1", panes)]);
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    let screen = block.until_it_has("Nothing can be removed");
    assert!(
        screen.has("kept: moira is running here"),
        "{}",
        screen.text()
    );
}

#[test]
fn it_fits_in_the_rail_and_scrolls() {
    let sandbox = merged(&["one", "two", "three", "four"]);
    let mut block = Block::open(&sandbox, &json!({"view": "rail"}), &no_sessions());
    block.size(40, 8);
    block.key("c");
    let screen = block.until_it_has("Remove 4 Worktrees?");
    assert!(
        screen.has("four") && !screen.has("two"),
        "{}",
        screen.text()
    );
    // What the keys do stays in sight.
    let screen = block.key("G");
    assert!(screen.has("two") && screen.has("Remove 4 Worktrees?") && screen.has("y remove"));
    assert!(block.key("g").has("four"));
}

#[test]
fn many_programs_do_not_hide_the_worktrees() {
    let sandbox = with_tabs(&[("login", &["window:1"])]);
    let folder = sandbox.path("home/moira.login");
    let programs = (1..=12).map(|number| {
        let (id, program) = (format!("block:{number}"), format!("program-{number}"));
        json!({"block_id": id, "folder": folder, "program": program})
    });
    let panes = programs.collect();
    sandbox.rex_panes(&["window:1"], &[("window:1", panes)]);
    let mut block = Block::open(&sandbox, &json!({"view": "rail"}), &no_sessions());
    block.size(40, 8);
    block.key("c");
    let screen = block.until_it_has("Remove 1 Worktree?");
    assert!(screen.has("program-1"), "{}", screen.text());
    let screens: Vec<String> = (0..20).map(|_| block.key("j").text()).collect();
    assert!(screens.iter().any(|text| text.contains("○ login")));
    assert!(screens.iter().any(|text| text.contains("program-12")));
}

#[test]
fn a_check_that_fails_says_why() {
    let mut sandbox = merged(&["one"]);
    sandbox.stub_wt_list("echo broken >&2; exit 1");
    let mut block = Block::inbox(&sandbox);
    block.size(100, 24);
    block.key("c");
    let screen = block.until_it_has("Found nothing to remove");
    assert!(
        screen.has("⚠ moira: ") && screen.has("broken"),
        "{}",
        screen.text()
    );
}

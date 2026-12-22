//! `moira link` and `moira unlink`, and the Issue Links in `moira list`.

use serde_json::{Value, json};

use crate::sandbox::{Run, Sandbox};

/// A sandbox with the repo `home/moira`, bound to the Linear teams `ENG` and
/// `OPS`, with the Worktree `feature`.
fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    sandbox.bind_to_linear("home/moira");
    sandbox
}

/// What `link` and `unlink` say about a branch of `home/moira`.
fn linked(sandbox: &Sandbox, branch: &str, key: Option<&str>) -> Value {
    json!({
        "project": "moira",
        "project_path": sandbox.path("home/moira"),
        "branch": branch,
        "key": key,
    })
}

fn assert_usage(run: &Run, message: &str) {
    assert_eq!(
        run.json(),
        json!({"error": {"kind": "usage", "message": message}})
    );
    assert_eq!(run.code, Some(2));
}

#[test]
fn link_and_unlink_are_about_the_current_worktree() {
    let sandbox = sandbox();
    let folder = "home/moira.feature";

    let run = sandbox.moira_in(folder, &["link", "ENG-12", "--json"]);
    assert_eq!(run.json(), linked(&sandbox, "feature", Some("ENG-12")));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"issue": "ENG-12"}}})
    );

    // At most one, in the Tracker's own spelling.
    let run = sandbox.moira_in(folder, &["link", "ops-3", "--json"]);
    assert_eq!(run.json(), linked(&sandbox, "feature", Some("OPS-3")));
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"issue": "OPS-3"}}})
    );

    // The second time there is nothing left to clear.
    for _ in 0..2 {
        let run = sandbox.moira_in(folder, &["unlink", "--json"]);
        assert_eq!(run.json(), linked(&sandbox, "feature", None));
        assert_eq!(run.stderr, "");
        assert_eq!(run.code, Some(0));
        assert_eq!(sandbox.state_of("home/moira"), json!({}));
    }
}

#[test]
fn branch_and_project_choose_another_worktree() {
    let sandbox = sandbox();
    sandbox.moira_in("home/moira", &["list"]);
    // A link needs the branch, not its Worktree.
    sandbox.run_in("home/moira", "git", &["branch", "idle"]);

    for branch in ["feature", "idle"] {
        let args = ["link", "ENG-1", "--branch", branch, "--json"];
        let run = sandbox.moira_in("home/moira", &args);
        assert_eq!(run.json(), linked(&sandbox, branch, Some("ENG-1")));
    }
    let args = ["--branch", "idle", "--project", "moira", "--json"];
    let run = sandbox.moira(&[&["link", "ENG-2"][..], &args].concat());
    assert_eq!(run.json(), linked(&sandbox, "idle", Some("ENG-2")));
    let run = sandbox.moira(&[&["unlink"][..], &args].concat());
    assert_eq!(run.json(), linked(&sandbox, "idle", None));
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"issue": "ENG-1"}}})
    );

    // Elsewhere, the current branch is none of the Project's.
    for command in [&["link", "ENG-2"][..], &["unlink"]] {
        let run = sandbox.moira(&[command, &["--project", "moira", "--json"]].concat());
        assert_usage(
            &run,
            "moira doesn't run in this Project, so say which --branch",
        );
    }
}

#[test]
fn unlink_keeps_the_worktrees_tabs() {
    let sandbox = sandbox();
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let folder = "home/moira.feature";
    sandbox.moira_in(folder, &["tab", "record", "feature", "--window=window:1"]);
    sandbox.moira_in(folder, &["link", "ENG-12"]);
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"issue": "ENG-12", "tabs": ["window:1"]}}})
    );

    sandbox.moira_in(folder, &["unlink"]);

    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"tabs": ["window:1"]}}})
    );
}

#[test]
fn only_a_key_of_the_projects_tracker_can_be_linked() {
    let sandbox = sandbox();
    let link = |key: &str| sandbox.moira_in("home/moira.feature", &["link", key, "--json"]);
    for key in ["MOIRA-12", "feature", "#42"] {
        let message = format!("{key} isn't an Issue key of this Project, such as ENG-12");
        assert_usage(&link(key), &message);
    }

    sandbox.config("");
    assert_usage(
        &link("ENG-12"),
        "moira has no Tracker: give its [project] table in config.toml an account and a scope",
    );
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_github_project_has_numbers_for_keys() {
    let sandbox = sandbox();
    let path = sandbox.path("home/moira");
    sandbox.config(&format!(
        "[tracker.hub]\nkind = \"github\"\n[project.{path:?}]\naccount = \"hub\"\n"
    ));

    let run = sandbox.moira_in("home/moira.feature", &["link", "#42", "--json"]);
    assert_eq!(run.json(), linked(&sandbox, "feature", Some("#42")));
}

#[test]
fn only_a_branch_that_can_have_a_worktree_can_be_linked() {
    let sandbox = sandbox();
    sandbox.run_in("home/moira", "git", &["checkout", "--quiet", "--detach"]);
    let detached = "this worktree is on no branch, so say which --branch";
    let run = sandbox.moira_in("home/moira", &["link", "ENG-1", "--json"]);
    assert_usage(&run, detached);
    sandbox.run_in("home/moira", "git", &["checkout", "--quiet", "main"]);

    let path = sandbox.path("home/moira");
    let main = format!("main is checked out in the Project's main worktree, {path}");
    for (args, message) in [
        (&[][..], main.as_str()),
        (&["--branch=main"], &main),
        (&["--branch=nowhere"], "there is no branch nowhere"),
        (&["--branch=a b"], "a b isn't a branch name"),
    ] {
        let run = sandbox.moira_in("home/moira", &[&["link", "ENG-1", "--json"], args].concat());
        assert_usage(&run, message);
    }
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn says_in_words_what_is_linked() {
    let sandbox = sandbox();
    for (args, said) in [
        (&["link", "eng-12"][..], "feature is for ENG-12\n"),
        (&["unlink"], "feature has no stored Issue Link\n"),
    ] {
        let run = sandbox.moira_in("home/moira.feature", args);
        assert_eq!(run.stdout, said);
        assert_eq!(run.stderr, "");
        assert_eq!(run.code, Some(0));
    }
}

/// The Issue of each Worktree of `home/moira`, by branch, in `moira list`.
fn issues(sandbox: &Sandbox) -> Value {
    let run = sandbox.moira_in("home/moira", &["list", "--json"]);
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    let rows = run.json()["projects"][0]["worktrees"].clone();
    let rows = rows.as_array().unwrap().iter();
    rows.map(|row| {
        let branch = row["branch"].as_str().unwrap().to_owned();
        (branch, row["issue"].clone())
    })
    .collect::<serde_json::Map<_, _>>()
    .into()
}

#[test]
fn list_shows_stored_links_and_marks_guesses() {
    let sandbox = sandbox();
    for branch in ["me/ops-3-login", "eng-7"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.moira_in("home/moira.feature", &["link", "ENG-12"]);
    // A stored link wins over a guess.
    sandbox.moira_in("home/moira.eng-7", &["link", "ENG-8"]);
    let before = sandbox.state_of("home/moira");

    let issue = |key, guess| json!({"key": key, "guess": guess, "shared": false});
    assert_eq!(
        issues(&sandbox),
        json!({
            "feature": issue("ENG-12", false),
            "me/ops-3-login": issue("OPS-3", true),
            "eng-7": issue("ENG-8", false),
        })
    );
    // A guess is never stored.
    assert_eq!(sandbox.state_of("home/moira"), before);

    let run = sandbox.moira(&["list"]);
    let home = sandbox.path("home");
    assert_eq!(
        run.stdout,
        format!(
            "\
moira  main  {home}/moira
  eng-7  {home}/moira.eng-7  ENG-8
  feature  {home}/moira.feature  ENG-12
  me/ops-3-login  {home}/moira.me-ops-3-login  OPS-3 (guess)
work (Linear)  never fetched, use moira refresh
"
        )
    );

    // Without a Tracker there is nothing to guess from.
    sandbox.config("");
    assert_eq!(
        issues(&sandbox),
        json!({
            "feature": issue("ENG-12", false),
            "me/ops-3-login": null,
            "eng-7": issue("ENG-8", false),
        })
    );
}

#[test]
fn several_worktrees_for_one_issue_are_flagged() {
    let sandbox = sandbox();
    for branch in ["eng-12-login", "eng-7"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.moira_in("home/moira.feature", &["link", "ENG-12"]);

    assert_eq!(
        issues(&sandbox),
        json!({
            "feature": {"key": "ENG-12", "guess": false, "shared": true},
            "eng-12-login": {"key": "ENG-12", "guess": true, "shared": true},
            "eng-7": {"key": "ENG-7", "guess": true, "shared": false},
        })
    );

    let run = sandbox.moira(&["list"]);
    for said in [
        "moira.feature  ENG-12 (several Worktrees)\n",
        "moira.eng-12-login  ENG-12 (guess, several Worktrees)\n",
    ] {
        assert!(run.stdout.contains(said), "{run:?}");
    }
}

/// Links `feature` to ENG-12 and records the Tab `window:1` for it.
fn link_and_record(sandbox: &Sandbox) {
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    let folder = "home/moira.feature";
    sandbox.moira_in(folder, &["tab", "record", "feature", "--window=window:1"]);
    sandbox.moira_in(folder, &["link", "ENG-12"]);
    assert_eq!(sandbox.state_of("home/moira"), linked_with_tab());
}

fn linked_with_tab() -> Value {
    json!({"worktrees": {"feature": {"issue": "ENG-12", "tabs": ["window:1"]}}})
}

fn remove_worktree(sandbox: &Sandbox) {
    let args = ["worktree", "remove", "../moira.feature"];
    sandbox.run_in("home/moira", "git", &args);
}

#[test]
fn list_drops_the_tabs_with_the_worktree_and_the_link_with_the_branch() {
    let sandbox = sandbox();
    link_and_record(&sandbox);
    issues(&sandbox);
    assert_eq!(sandbox.state_of("home/moira"), linked_with_tab());

    remove_worktree(&sandbox);
    assert_eq!(issues(&sandbox), json!({}));
    let link = json!({"worktrees": {"feature": {"issue": "ENG-12"}}});
    assert_eq!(sandbox.state_of("home/moira"), link);

    // Also while the main worktree has the branch.
    sandbox.run_in("home/moira", "git", &["checkout", "--quiet", "feature"]);
    issues(&sandbox);
    assert_eq!(sandbox.state_of("home/moira"), link);

    sandbox.run_in("home/moira", "git", &["checkout", "--quiet", "main"]);
    sandbox.run_in("home/moira", "git", &["branch", "--quiet", "-D", "feature"]);
    issues(&sandbox);
    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_branch_left_only_on_a_remote_is_gone_too() {
    let sandbox = sandbox();
    sandbox.moira_in("home/moira.feature", &["link", "ENG-12"]);
    let path = sandbox.path("home/origin.git");
    sandbox.run_in(
        "home/moira",
        "git",
        &["clone", "--quiet", "--bare", ".", &path],
    );
    sandbox.run_in("home/moira", "git", &["remote", "add", "origin", &path]);
    sandbox.run_in("home/moira", "git", &["fetch", "--quiet", "origin"]);
    std::fs::create_dir(sandbox.dir("config/worktrunk")).unwrap();
    std::fs::write(
        sandbox.dir("config/worktrunk/config.toml"),
        "[list]\nremotes = true\n",
    )
    .unwrap();
    remove_worktree(&sandbox);
    sandbox.run_in("home/moira", "git", &["branch", "--quiet", "-D", "feature"]);

    issues(&sandbox);

    assert_eq!(sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_worktree_in_the_middle_of_a_rebase_keeps_its_records() {
    let sandbox = sandbox();
    link_and_record(&sandbox);
    sandbox.commit("home/moira.feature", "Second");
    let output = sandbox
        .command("git")
        .current_dir(sandbox.dir("home/moira.feature"))
        .args([
            "rebase",
            "--quiet",
            "--force-rebase",
            "--exec=false",
            "HEAD~1",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "the rebase stops at `false`");

    issues(&sandbox);

    assert_eq!(sandbox.state_of("home/moira"), linked_with_tab());
}

#[test]
fn a_failed_wt_list_drops_nothing() {
    let mut sandbox = sandbox();
    link_and_record(&sandbox);
    issues(&sandbox);
    remove_worktree(&sandbox);
    sandbox.run_in("home/moira", "git", &["branch", "--quiet", "-D", "feature"]);

    sandbox.stub_wt_list("exit 1");
    let run = sandbox.moira(&["list", "--json"]);
    assert_eq!(run.json()["projects"][0]["old"], true);
    assert_eq!(sandbox.state_of("home/moira"), linked_with_tab());

    // Here only the look at the branches fails, so the link stays.
    sandbox.stub_wt_list(
        r#"case "$*" in *--branches*) exit 1 ;; esac; echo '{"schema": 2, "items": []}'"#,
    );
    let run = sandbox.moira(&["list", "--json"]);
    assert_eq!(run.json()["projects"][0]["old"], false);
    assert_eq!(
        sandbox.state_of("home/moira"),
        json!({"worktrees": {"feature": {"issue": "ENG-12"}}})
    );
}

#[test]
fn a_locked_state_does_not_stop_list_from_answering() {
    let sandbox = sandbox();
    link_and_record(&sandbox);
    remove_worktree(&sandbox);
    let lock = std::fs::File::open(sandbox.dir("state/moira/state.lock")).unwrap();
    lock.lock().unwrap();

    let run = sandbox.moira(&["list", "--json"]);

    assert_eq!(run.json()["projects"][0]["worktrees"], json!([]));
    assert!(
        run.stderr.starts_with("warning: can't drop old records: "),
        "{run:?}"
    );
    assert_eq!(run.code, Some(0));
    assert_eq!(sandbox.state_of("home/moira"), linked_with_tab());
}

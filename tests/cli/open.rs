//! `moira open`: making or finding the Worktree of a branch.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::sandbox::Sandbox;

/// What `moira open --json` says about a Worktree of `home/moira`.
fn opened(sandbox: &Sandbox, branch: &str, folder: &str, created: bool) -> Value {
    json!({
        "project": "moira",
        "project_path": sandbox.path("home/moira"),
        "branch": branch,
        "path": sandbox.path(folder),
        "created": created,
        "tab": null,
        "session_id": null,
        "writes": [],
        "warnings": [],
    })
}

/// The branches of the Project's Worktrees, as `moira list` shows them.
fn worktrees(sandbox: &Sandbox) -> Vec<String> {
    let run = sandbox.moira_in("home/moira", &["list", "--json"]);
    let rows = run.json()["projects"][0]["worktrees"].clone();
    let rows = rows.as_array().unwrap().iter();
    rows.map(|row| row["branch"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_new_branch_gets_a_worktree_that_is_found_the_next_time() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    let open = ["open", "feature/login", "--no-tab", "--json"];

    let run = sandbox.moira_in("home/moira", &open);
    let folder = "home/moira.feature-login";
    assert_eq!(run.json(), opened(&sandbox, "feature/login", folder, true));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert!(sandbox.dir(folder).join(".git").exists());

    // From inside the Worktree itself, too.
    let run = sandbox.moira_in(folder, &open);
    assert_eq!(run.json(), opened(&sandbox, "feature/login", folder, false));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert_eq!(worktrees(&sandbox), ["feature/login"]);
}

#[test]
fn says_in_words_whether_the_worktree_is_new() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    let path = sandbox.path("home/moira.feature");

    for said in ["Created", "Found"] {
        let run = sandbox.moira_in("home/moira", &["open", "feature", "--no-tab"]);
        assert_eq!(run.stdout, format!("{said} Worktree feature at {path}\n"));
        assert_eq!(run.stderr, "");
        assert_eq!(run.code, Some(0));
    }
}

#[test]
fn a_worktree_made_without_wt_is_found_where_it_is() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.run_in(
        "home/moira",
        "git",
        &["worktree", "add", "--quiet", "-b", "fix", "../elsewhere"],
    );

    let run = sandbox.moira_in("home/moira", &["open", "fix", "--no-tab", "--json"]);

    assert_eq!(run.json(), opened(&sandbox, "fix", "home/elsewhere", false));
}

#[test]
fn an_existing_branch_gets_a_worktree_with_its_own_commits() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.run_in("home/moira", "git", &["branch", "idle"]);

    let run = sandbox.moira_in("home/moira", &["open", "idle", "--no-tab", "--json"]);

    assert_eq!(
        run.json(),
        opened(&sandbox, "idle", "home/moira.idle", true)
    );
}

#[test]
fn a_branch_that_is_only_on_the_remote_is_checked_out_from_there() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/source");
    sandbox.run_in(
        "home/source",
        "git",
        &["checkout", "--quiet", "-b", "shared"],
    );
    sandbox.commit("home/source", "Shared");
    sandbox.run_in("home/source", "git", &["checkout", "--quiet", "main"]);
    sandbox.run_in("home", "git", &["clone", "--quiet", "source", "moira"]);

    let run = sandbox.moira_in("home/moira", &["open", "shared", "--no-tab", "--json"]);

    assert_eq!(
        run.json(),
        opened(&sandbox, "shared", "home/moira.shared", true)
    );
    assert_eq!(sandbox.last_commit("home/moira.shared"), "Shared");
}

#[test]
fn project_chooses_another_project() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.repo("home/other");
    sandbox.moira_in("home/moira", &["list"]);

    let run = sandbox.moira_in(
        "home/other",
        &[
            "open",
            "feature",
            "--project",
            "moira",
            "--no-tab",
            "--json",
        ],
    );

    assert_eq!(
        run.json(),
        opened(&sandbox, "feature", "home/moira.feature", true)
    );
}

#[test]
fn outside_a_project_it_needs_one() {
    let sandbox = Sandbox::new();

    let run = sandbox.moira(&["open", "feature", "--no-tab", "--json"]);

    assert_eq!(
        run.json(),
        json!({"error": {
            "kind": "not_a_project",
            "message": "this folder isn't in a Project: run moira inside a git repo, or use --project",
        }})
    );
    assert_eq!(run.code, Some(1));
}

#[test]
fn a_missing_project_is_not_a_project() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.moira_in("home/moira", &["list"]);
    std::fs::remove_dir_all(sandbox.dir("home/moira")).unwrap();

    let run = sandbox.moira(&["open", "feature", "--project", "moira", "--json"]);

    let path = sandbox.path("home/moira");
    assert_eq!(
        run.json(),
        json!({"error": {
            "kind": "not_a_project",
            "message": format!("the Project at {path} is missing"),
        }})
    );
}

#[test]
fn what_is_not_a_branch_name_is_wrong_usage() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    // Most of these mean something else to wt.
    for name in ["-", "^", "@", "@{-1}", "pr:12", "../moira", "a b", "a/"] {
        let run = sandbox.moira_in("home/moira", &["open", name, "--no-tab", "--json"]);

        let message = format!("{name} isn't a branch name");
        assert_eq!(
            run.json(),
            json!({"error": {"kind": "usage", "message": message}})
        );
        assert_eq!(run.code, Some(2), "{name}");
    }
    assert!(worktrees(&sandbox).is_empty());
}

#[test]
fn the_main_worktree_is_not_a_worktree_to_open() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");

    let run = sandbox.moira_in("home/moira", &["open", "main", "--no-tab", "--json"]);

    let path = sandbox.path("home/moira");
    assert_eq!(
        run.json(),
        json!({"error": {
            "kind": "usage",
            "message": format!("main is checked out in the Project's main worktree, {path}"),
        }})
    );
    assert_eq!(run.code, Some(2));
}

#[test]
fn base_is_where_a_new_branch_starts() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.run_in("home/moira", "git", &["checkout", "--quiet", "-b", "stack"]);
    sandbox.commit("home/moira", "Stacked");
    sandbox.run_in("home/moira", "git", &["checkout", "--quiet", "main"]);

    let open = |args: &[&str]| {
        let run = sandbox.moira_in(
            "home/moira",
            &[&["open", "--no-tab", "--json"], args].concat(),
        );
        assert_eq!(run.code, Some(0), "{run:?}");
        run.json()
    };
    open(&["top", "--base", "stack"]);
    open(&["plain"]);

    assert_eq!(sandbox.last_commit("home/moira.top"), "Stacked");
    assert_eq!(sandbox.last_commit("home/moira.plain"), "First");

    // A branch that exists already has its base.
    let mut expected = opened(&sandbox, "plain", "home/moira.plain", false);
    expected["warnings"] = json!(["plain already exists, so --base changes nothing"]);
    assert_eq!(open(&["plain", "--base", "stack"]), expected);
    assert_eq!(sandbox.last_commit("home/moira.plain"), "First");
}

#[test]
fn a_base_that_does_not_exist_is_wt_failed_and_makes_nothing() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");

    let run = sandbox.moira_in(
        "home/moira",
        &["open", "feature", "--base", "nowhere", "--json"],
    );

    let error = &run.json()["error"];
    assert_eq!(error["kind"], "wt_failed", "{run:?}");
    assert!(error["message"].as_str().unwrap().contains("nowhere"));
    assert_eq!(run.code, Some(1));
    assert!(worktrees(&sandbox).is_empty());
}

#[test]
fn unapproved_hooks_need_approval_and_nothing_is_made() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.project_hooks(
        "home/moira",
        "\
pre-start = 'touch started'
post-start = { server = 'touch {{ branch }}' }
pre-merge = 'touch merged'
",
    );
    let message = "this Project has hooks nobody approved: use --approve-hooks to run them \
                   this time, or --no-hooks to skip every hook";

    let run = sandbox.moira_in("home/moira", &["open", "feature", "--json"]);
    // Hooks that opening doesn't run aren't listed.
    assert_eq!(
        run.json(),
        json!({"error": {
            "kind": "hooks_need_approval",
            "message": message,
            "hooks": [
                {"type": "pre-start", "name": null, "command": "touch started"},
                {"type": "post-start", "name": "server", "command": "touch {{ branch }}"},
            ],
        }})
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(1));

    let run = sandbox.moira_in("home/moira", &["open", "feature"]);
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        format!(
            "\
error: {message}
  pre-start: touch started
  post-start server: touch {{{{ branch }}}}
"
        )
    );
    assert_eq!(run.code, Some(1));
    assert!(worktrees(&sandbox).is_empty());
}

#[test]
fn approve_hooks_runs_them_and_no_hooks_skips_them() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.project_hooks("home/moira", "pre-start = 'touch started'");

    for (branch, flag, ran) in [
        ("one", "--approve-hooks", true),
        ("two", "--no-hooks", false),
    ] {
        let run = sandbox.moira_in("home/moira", &["open", branch, flag, "--no-tab", "--json"]);

        let folder = format!("home/moira.{branch}");
        assert_eq!(run.json(), opened(&sandbox, branch, &folder, true));
        assert_eq!(run.code, Some(0));
        assert_eq!(sandbox.dir(&folder).join("started").exists(), ran);
    }

    // The approval was for that call only.
    let run = sandbox.moira_in("home/moira", &["open", "three", "--json"]);
    assert_eq!(run.json()["error"]["kind"], "hooks_need_approval");

    let both = ["open", "three", "--approve-hooks", "--no-hooks", "--json"];
    let run = sandbox.moira_in("home/moira", &both);
    assert_eq!(run.json()["error"]["kind"], "usage");
    assert_eq!(run.code, Some(2));
}

#[test]
fn an_existing_worktree_needs_approval_only_for_the_hooks_it_runs() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    let open = ["open", "feature", "--no-tab", "--json"];

    sandbox.project_hooks("home/moira", "pre-start = 'true'");
    let run = sandbox.moira_in("home/moira", &open);
    assert_eq!(
        run.json(),
        opened(&sandbox, "feature", "home/moira.feature", false)
    );

    sandbox.project_hooks("home/moira", "pre-start = 'true'\npost-switch = 'true'");
    let run = sandbox.moira_in("home/moira", &open);
    assert_eq!(
        run.json()["error"]["hooks"],
        json!([{"type": "post-switch", "name": null, "command": "true"}])
    );
}

#[test]
fn background_hooks_do_not_hold_moira_up() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.project_hooks("home/moira", "post-start = 'sleep 10'");

    let start = Instant::now();
    let run = sandbox.moira_in("home/moira", &["open", "feature", "--approve-hooks"]);

    assert_eq!(run.code, Some(0), "{run:?}");
    assert!(start.elapsed() < Duration::from_secs(8));
}

#[test]
fn a_worktree_whose_hook_failed_is_created_with_a_warning() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.project_hooks("home/moira", "pre-start = 'echo no database; exit 1'");

    let run = sandbox.moira_in(
        "home/moira",
        &["open", "feature", "--approve-hooks", "--no-tab", "--json"],
    );
    let mut json = run.json();
    let warnings = json["warnings"].take();
    json["warnings"] = json!([]);
    assert_eq!(
        json,
        opened(&sandbox, "feature", "home/moira.feature", true)
    );
    assert_eq!(warnings.as_array().unwrap().len(), 1);
    let warning = warnings[0].as_str().unwrap();
    assert!(warning.starts_with("`wt switch` failed: "), "{warning}");
    assert!(warning.contains("no database"), "{warning}");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira_in("home/moira", &["open", "other", "--approve-hooks"]);
    let path = sandbox.path("home/moira.other");
    assert_eq!(run.stdout, format!("Created Worktree other at {path}\n"));
    assert!(run.stderr.starts_with("warning: `wt switch` failed: "));
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_worktree_someone_else_made_at_the_same_time_is_found() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    // The user's own hook runs after wt saw that there is no such branch.
    std::fs::create_dir(sandbox.dir("config/worktrunk")).unwrap();
    std::fs::write(
        sandbox.dir("config/worktrunk/config.toml"),
        "pre-switch = 'git worktree add --quiet -b feature ../moira.feature'\n",
    )
    .unwrap();

    let run = sandbox.moira_in("home/moira", &["open", "feature", "--no-tab", "--json"]);

    let mut json = run.json();
    let warnings = json["warnings"].take();
    json["warnings"] = json!([]);
    assert_eq!(
        json,
        opened(&sandbox, "feature", "home/moira.feature", false)
    );
    let warning = warnings[0].as_str().unwrap();
    assert!(warning.contains("already exists"), "{warning}");
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_worktree_whose_folder_is_gone_is_not_found() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    std::fs::remove_dir_all(sandbox.dir("home/moira.feature")).unwrap();

    let run = sandbox.moira_in("home/moira", &["open", "feature", "--json"]);

    let error = &run.json()["error"];
    assert_eq!(error["kind"], "wt_failed", "{run:?}");
    assert!(error["message"].as_str().unwrap().contains("stale"));
    assert_eq!(run.code, Some(1));
}

#[test]
fn opening_the_main_worktree_runs_no_hooks() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.project_hooks("home/moira", "pre-switch = 'touch ran'");

    for flags in [&[][..], &["--approve-hooks"]] {
        let args = [&["open", "main", "--json"], flags].concat();
        let run = sandbox.moira_in("home/moira", &args);

        assert_eq!(run.json()["error"]["kind"], "usage", "{run:?}");
        assert!(!sandbox.dir("home/moira/ran").exists());
    }
}

#[test]
fn a_relative_base_is_relative_to_where_moira_runs() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "stack");
    sandbox.commit("home/moira.stack", "Stacked");

    for (branch, base) in [("one", "@"), ("two", "HEAD")] {
        let args = ["open", branch, "--base", base, "--no-tab", "--json"];
        let run = sandbox.moira_in("home/moira.stack", &args);

        let folder = format!("home/moira.{branch}");
        assert_eq!(run.json(), opened(&sandbox, branch, &folder, true));
        assert_eq!(sandbox.last_commit(&folder), "Stacked", "{base}");
    }
}

/// A sandbox where the Project's session is `session:a` and the Worktree
/// `feature` has the Tabs `window:1` and `window:2`.
fn with_records() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.rex_service("active");
    let a = Some("session:a");
    sandbox.rex_finds(&[("session:a", a)]);
    sandbox.rex_finds(&[("window:1", a)]);
    sandbox.rex_finds(&[("window:2", a), ("window:1", a)]);
    for args in [
        ["session", "use", "session:a"].as_slice(),
        &["tab", "record", "feature", "--window=window:1"],
        &["tab", "record", "feature", "--window=window:2"],
    ] {
        let run = sandbox.moira_in("home/moira", args);
        assert_eq!(run.code, Some(0), "{run:?}");
    }
    sandbox
}

#[test]
fn returns_the_oldest_living_tab_where_it_is_now_and_the_session() {
    let sandbox = with_records();
    let records = sandbox.state_of("home/moira");
    let (a, b) = (Some("session:a"), Some("session:b"));
    let tab = |window, session| json!({"window_id": window, "session_id": session});

    for (session, first, second, expected_session, expected_tab) in [
        (a, a, a, json!("session:a"), tab("window:1", "session:a")),
        // Someone moved the first one, or closed it.
        (a, b, a, json!("session:a"), tab("window:1", "session:b")),
        (a, None, b, json!("session:a"), tab("window:2", "session:b")),
        (a, None, None, json!("session:a"), Value::Null),
        (None, None, None, Value::Null, Value::Null),
    ] {
        sandbox.rex_finds(&[
            ("window:1", first),
            ("window:2", second),
            ("session:a", session),
        ]);

        let run = sandbox.moira_in("home/moira", &["open", "feature", "--json"]);

        assert_eq!(run.json()["session_id"], expected_session);
        assert_eq!(run.json()["tab"], expected_tab);
        assert_eq!(run.code, Some(0));
        // Undo Close can bring a Tab back.
        assert_eq!(sandbox.state_of("home/moira"), records);
    }
}

#[test]
fn without_records_there_is_no_tab_and_no_session() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.rex_service("active");
    sandbox.reply("rex --autostart=false api call server.status", "echo '{}'");

    let run = sandbox.moira_in("home/moira", &["open", "feature", "--json"]);

    assert_eq!(
        run.json(),
        opened(&sandbox, "feature", "home/moira.feature", true)
    );
}

#[test]
fn without_rex_it_fails_but_keeps_the_worktree_and_the_records() {
    let sandbox = with_records();
    let records = sandbox.state_of("home/moira");
    sandbox.rex_service("inactive");
    let path = sandbox.path("home/moira.feature");

    for branch in ["feature", "other"] {
        let run = sandbox.moira_in("home/moira", &["open", branch, "--json"]);

        let path = path.replace("feature", branch);
        assert_eq!(
            run.json(),
            json!({"error": {
                "kind": "rex_unavailable",
                "message": format!("Rex isn't running. The Worktree {branch} is at {path}"),
            }})
        );
        assert_eq!(run.code, Some(1));
    }
    assert_eq!(worktrees(&sandbox), ["feature", "other"]);
    assert_eq!(sandbox.state_of("home/moira"), records);
}

#[test]
fn without_rex_a_failed_hook_is_still_reported() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.rex_service("inactive");
    sandbox.project_hooks("home/moira", "pre-start = 'echo no database; exit 1'");

    let args = ["open", "feature", "--approve-hooks", "--json"];
    let run = sandbox.moira_in("home/moira", &args);

    assert_eq!(run.json()["error"]["kind"], "rex_unavailable");
    assert!(run.stderr.starts_with("warning: `wt switch` failed: "));
    assert!(run.stderr.contains("no database"), "{run:?}");
}

#[test]
fn no_tab_or_no_json_leaves_rex_alone() {
    let sandbox = with_records();
    let calls = sandbox.calls();

    for flag in ["--no-tab --json", "--no-tab", ""] {
        let mut args = vec!["open", "feature"];
        args.extend(flag.split_whitespace());
        let run = sandbox.moira_in("home/moira", &args);
        assert_eq!(run.code, Some(0), "{run:?}");
    }

    assert_eq!(sandbox.calls(), calls);
}

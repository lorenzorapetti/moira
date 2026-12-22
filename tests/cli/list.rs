//! `moira list`: registering Projects and showing their Worktrees.

use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::sandbox::Sandbox;

/// The row of a Project with nothing but its main worktree, on `main`.
fn project(sandbox: &Sandbox, name: &str, folder: &str) -> Value {
    json!({
        "name": name,
        "path": sandbox.path(folder),
        "branch": "main",
        "missing": false,
        "old": false,
        "error": null,
        "session_id": null,
        "worktrees": [],
        "unmanaged": [],
        "issues": [],
    })
}

/// A Worktree without an Issue, of a Project without a Tracker and a Forge.
fn worktree(sandbox: &Sandbox, branch: &str, folder: &str) -> Value {
    json!({
        "branch": branch,
        "path": sandbox.path(folder),
        "issue": null,
        "pr": null,
        "pr_lookup": {"outcome": "no_forge"},
        "tabs": [],
    })
}

#[test]
fn the_first_run_in_a_repo_registers_it_as_a_project() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/code/moira");

    let run = sandbox.moira(&["list", "--json"]);
    assert_eq!(
        run.json(),
        json!({"projects": [], "sources": [], "folders": []})
    );
    assert!(!sandbox.dir("state/moira").exists());

    let run = sandbox.moira_in("home/code/moira", &["list", "--json"]);
    let expected = json!({"projects": [project(&sandbox, "moira", "home/code/moira")], "sources": [], "folders": []});
    assert_eq!(run.json(), expected);
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));

    // It stays registered when moira runs somewhere else.
    assert_eq!(sandbox.moira(&["list", "--json"]).json(), expected);
    let state = std::fs::read_to_string(sandbox.dir("state/moira/state.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&state).unwrap(),
        json!({"version": 1, "projects": {sandbox.path("home/code/moira"): {}}})
    );
}

#[test]
fn a_row_has_the_recorded_session_and_tabs_without_asking_rex_about_them() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.rex_service("active");
    sandbox.rex_finds(&[("session:a", Some("session:a"))]);
    sandbox.rex_finds(&[("window:1", Some("session:a"))]);
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira", &["session", "use", "session:a"]);
    let record = ["tab", "record", "feature", "--window", "window:1"];
    sandbox.moira_in("home/moira", &record);
    let calls = sandbox.calls();

    let run = sandbox.moira(&["list", "--json"]);

    let row = &run.json()["projects"][0];
    assert_eq!(row["session_id"], "session:a");
    assert_eq!(row["worktrees"][0]["tabs"], json!(["window:1"]));
    assert_eq!(sandbox.calls(), calls);
}

#[test]
fn a_run_in_a_worktree_or_a_subfolder_registers_the_main_worktree() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    std::fs::create_dir(sandbox.dir("home/moira.feature/src")).unwrap();

    let run = sandbox.moira_in("home/moira.feature/src", &["list", "--json"]);

    let mut expected = project(&sandbox, "moira", "home/moira");
    expected["worktrees"] = json!([worktree(&sandbox, "feature", "home/moira.feature")]);
    assert_eq!(
        run.json(),
        json!({"projects": [expected], "sources": [], "folders": []})
    );
}

#[test]
fn shows_every_project_with_its_worktrees_and_unmanaged_ones() {
    let sandbox = Sandbox::new();
    for repo in ["home/beta", "home/alpha"] {
        sandbox.repo(repo);
        sandbox.moira_in(repo, &["list"]);
    }
    sandbox.worktree("home/alpha", "feature/login");
    // A Worktree made without wt, where wt wouldn't put it.
    sandbox.run_in(
        "home/alpha",
        "git",
        &["worktree", "add", "--quiet", "-b", "fix", "../elsewhere"],
    );
    sandbox.run_in(
        "home/alpha",
        "git",
        &["worktree", "add", "--quiet", "--detach", "../loose"],
    );

    let run = sandbox.moira(&["list", "--json"]);
    let mut alpha = project(&sandbox, "alpha", "home/alpha");
    alpha["worktrees"] = json!([
        worktree(&sandbox, "feature/login", "home/alpha.feature-login"),
        worktree(&sandbox, "fix", "home/elsewhere"),
    ]);
    alpha["unmanaged"] = json!([{"path": sandbox.path("home/loose")}]);
    assert_eq!(
        run.json(),
        json!({"projects": [alpha, project(&sandbox, "beta", "home/beta")], "sources": [], "folders": []})
    );

    let run = sandbox.moira(&["list"]);
    let home = sandbox.path("home");
    assert_eq!(
        run.stdout,
        format!(
            "\
alpha  main  {home}/alpha
  feature/login  {home}/alpha.feature-login
  fix  {home}/elsewhere
  (detached)  {home}/loose  unmanaged
beta  main  {home}/beta
"
        )
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_project_in_a_bare_repo_lists_every_worktree() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/source");
    sandbox.run_in(
        "home",
        "git",
        &["clone", "--quiet", "--bare", "source", "bare"],
    );
    sandbox.run_in(
        "home/bare",
        "git",
        &["worktree", "add", "--quiet", "../main", "main"],
    );

    let run = sandbox.moira_in("home/main", &["list", "--json"]);

    let mut expected = project(&sandbox, "bare", "home/bare");
    expected["branch"] = Value::Null;
    expected["worktrees"] = json!([worktree(&sandbox, "main", "home/main")]);
    assert_eq!(
        run.json(),
        json!({"projects": [expected], "sources": [], "folders": []})
    );
}

#[test]
fn a_project_whose_path_is_gone_is_shown_as_missing() {
    let sandbox = Sandbox::new();
    // A repo around it must not be taken for the Project itself.
    sandbox.repo("home/outer");
    sandbox.repo("home/outer/moira");
    sandbox.moira_in("home/outer/moira", &["list"]);
    let mut expected = project(&sandbox, "moira", "home/outer/moira");
    expected["branch"] = Value::Null;
    expected["missing"] = json!(true);

    std::fs::remove_dir_all(sandbox.dir("home/outer/moira/.git")).unwrap();
    let run = sandbox.moira(&["list", "--json"]);
    assert_eq!(
        run.json(),
        json!({"projects": [expected], "sources": [], "folders": []})
    );

    std::fs::remove_dir_all(sandbox.dir("home/outer/moira")).unwrap();
    let run = sandbox.moira(&["list", "--json"]);
    assert_eq!(
        run.json(),
        json!({"projects": [expected], "sources": [], "folders": []})
    );
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira(&["list"]);
    let path = sandbox.path("home/outer/moira");
    assert_eq!(run.stdout, format!("moira  {path}  missing\n"));
}

#[test]
fn a_wt_list_moira_cannot_read_is_wt_failed() {
    for (script, reason) in [
        (
            "echo '{\"schema\": 3, \"items\": []}'",
            "its JSON doesn't have schema 2",
        ),
        ("echo '[]'", "its JSON doesn't have schema 2"),
        ("echo '{\"schema\":'", "can't read its JSON: "),
        ("echo '{\"schema\": 2}'", "can't read its JSON: "),
        ("echo boom >&2; exit 1", "boom"),
    ] {
        let mut sandbox = Sandbox::new();
        sandbox.repo("home/moira");
        sandbox.stub_wt_list(script);

        let run = sandbox.moira_in("home/moira", &["list", "--json"]);

        let row = &run.json()["projects"][0];
        assert_eq!(row["error"]["kind"], "wt_failed", "{run:?}");
        let message = row["error"]["message"].as_str().unwrap();
        assert!(
            message.starts_with(&format!("`wt list` failed: {reason}")),
            "{message}"
        );
        // Nothing was cached yet, so there are no old rows either.
        assert_eq!(row["old"], false);
        assert_eq!(row["worktrees"], json!([]));
        assert_eq!(run.code, Some(0));
    }
}

#[test]
fn a_failing_wt_list_shows_the_last_known_worktrees_as_old() {
    let mut sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.worktree("home/moira", "feature");
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.stub_wt_list("echo boom >&2; exit 1");

    let run = sandbox.moira(&["list", "--json"]);
    let mut expected = project(&sandbox, "moira", "home/moira");
    expected["old"] = json!(true);
    expected["error"] = json!({"kind": "wt_failed", "message": "`wt list` failed: boom"});
    expected["worktrees"] = json!([worktree(&sandbox, "feature", "home/moira.feature")]);
    assert_eq!(
        run.json(),
        json!({"projects": [expected], "sources": [], "folders": []})
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira(&["list"]);
    let home = sandbox.path("home");
    assert_eq!(
        run.stdout,
        format!("moira  main  {home}/moira  old\n  feature  {home}/moira.feature  old\n")
    );
    assert_eq!(run.stderr, "warning: moira: `wt list` failed: boom\n");
    assert_eq!(run.code, Some(0));
}

#[test]
fn slow_wt_lists_run_in_parallel_and_stop_after_2_seconds() {
    let mut sandbox = Sandbox::new();
    for repo in ["home/one", "home/two", "home/three"] {
        sandbox.repo(repo);
        sandbox.moira_in(repo, &["list"]);
    }
    sandbox.stub_wt_list("exec sleep 20");

    let start = Instant::now();
    let run = sandbox.moira(&["list", "--json"]);
    let took = start.elapsed();

    // One after the other they would take 6 s.
    assert!(took >= Duration::from_secs(2), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    for row in run.json()["projects"].as_array().unwrap() {
        assert_eq!(row["old"], true);
        assert_eq!(row["branch"], "main");
        assert_eq!(
            row["error"],
            json!({"kind": "wt_failed", "message": "`wt list` failed: it took over 2 s"})
        );
    }
}

#[test]
fn branches_without_a_worktree_are_not_listed() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.run_in("home/moira", "git", &["branch", "idle"]);
    std::fs::create_dir(sandbox.dir("config/worktrunk")).unwrap();
    std::fs::write(
        sandbox.dir("config/worktrunk/config.toml"),
        "[list]\nbranches = true\n",
    )
    .unwrap();

    let run = sandbox.moira_in("home/moira", &["list", "--json"]);

    assert_eq!(
        run.json(),
        json!({"projects": [project(&sandbox, "moira", "home/moira")], "sources": [], "folders": []})
    );
}

#[test]
fn a_broken_wt_shows_the_last_known_worktrees_as_old() {
    let mut sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.stub_wt("broken");

    let run = sandbox.moira(&["list", "--json"]);

    let mut expected = project(&sandbox, "moira", "home/moira");
    expected["old"] = json!(true);
    expected["error"] = json!({
        "kind": "wt_failed",
        "message": "`wt --version` failed: wt: broken install",
    });
    assert_eq!(
        run.json(),
        json!({"projects": [expected], "sources": [], "folders": []})
    );
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_wt_that_hangs_after_its_output_is_stopped_too() {
    let mut sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.moira_in("home/moira", &["list"]);
    sandbox.stub_wt_list("exec >&- 2>&-; exec sleep 20");

    let start = Instant::now();
    let run = sandbox.moira(&["list", "--json"]);

    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(run.json()["projects"][0]["old"], true);
}

#[test]
fn a_damaged_cache_counts_as_missing() {
    let mut sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.moira_in("home/moira", &["list"]);
    let cache = sandbox.dir("cache/moira/v1/wt-list");
    let files: Vec<_> = std::fs::read_dir(cache).unwrap().collect();
    assert_eq!(files.len(), 1);
    std::fs::write(files[0].as_ref().unwrap().path(), "{").unwrap();
    sandbox.stub_wt_list("exit 1");

    let run = sandbox.moira(&["list", "--json"]);

    assert_eq!(run.json()["projects"][0]["old"], false);
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_cache_that_cannot_be_written_only_warns() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    std::fs::remove_dir(sandbox.dir("cache")).unwrap();
    std::fs::write(sandbox.dir("cache"), "").unwrap();

    let run = sandbox.moira_in("home/moira", &["list", "--json"]);

    assert_eq!(
        run.json(),
        json!({"projects": [project(&sandbox, "moira", "home/moira")], "sources": [], "folders": []})
    );
    assert!(run.stderr.starts_with("warning: can't cache "), "{run:?}");
    assert_eq!(run.stderr.lines().count(), 1);
    assert_eq!(run.code, Some(0));
}

#[test]
fn project_takes_a_name_or_a_path() {
    let sandbox = Sandbox::new();
    for repo in ["home/alpha", "home/beta"] {
        sandbox.repo(repo);
        sandbox.moira_in(repo, &["list"]);
    }
    sandbox.worktree("home/alpha", "feature");
    let absolute = sandbox.path("home/alpha");
    let worktree = sandbox.path("home/alpha.feature");
    let listed = |argument: &str| {
        let run = sandbox.moira(&["list", "--json", "--project", argument]);
        assert_eq!(run.code, Some(0), "{run:?}");
        let projects = run.json()["projects"].as_array().unwrap().clone();
        projects
            .iter()
            .map(|project| project["path"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };

    for argument in ["alpha", "./alpha/", "alpha.feature", &absolute, &worktree] {
        assert_eq!(listed(argument), [absolute.as_str()], "{argument}");
    }

    // A path still finds a missing Project.
    std::fs::remove_dir_all(sandbox.dir("home/alpha")).unwrap();
    for argument in ["alpha", "./alpha/", &absolute] {
        assert_eq!(listed(argument), [absolute.as_str()], "{argument}");
    }
}

#[test]
fn an_empty_project_is_wrong_usage() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");

    let run = sandbox.moira_in("home/moira", &["list", "--json", "--project", ""]);

    assert_eq!(run.json()["error"]["kind"], "usage");
    assert_eq!(run.code, Some(2));
}

#[test]
fn an_ambiguous_project_name_is_an_error_that_lists_the_paths() {
    let sandbox = Sandbox::new();
    for repo in ["home/me/moira", "home/work/moira"] {
        sandbox.repo(repo);
        sandbox.moira_in(repo, &["list"]);
    }

    let run = sandbox.moira(&["list", "--json", "--project", "moira"]);

    let (me, work) = (
        sandbox.path("home/me/moira"),
        sandbox.path("home/work/moira"),
    );
    assert_eq!(
        run.json(),
        json!({"error": {
            "kind": "ambiguous_project",
            "message": format!("several Projects are named moira, use a path: {me}, {work}"),
        }})
    );
    assert_eq!(run.code, Some(1));

    let run = sandbox.moira(&["list", "--json", "--project", &work]);
    assert_eq!(run.json()["projects"][0]["path"], work);
}

#[test]
fn a_project_moira_does_not_know_is_not_a_project() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/new");
    for argument in ["nowhere", ".", "new"] {
        let run = sandbox.moira(&["list", "--json", "--project", argument]);
        assert_eq!(
            run.json(),
            json!({"error": {
                "kind": "not_a_project",
                "message": format!("{argument} isn't a Project: run moira inside its repo once to add it"),
            }})
        );
        assert_eq!(run.code, Some(1));
    }
}

#[test]
fn folders_from_zoxide_that_are_the_main_folder_of_a_repo_are_listed() {
    let sandbox = Sandbox::new();
    for repo in ["home/moira", "home/new", "home/other"] {
        sandbox.repo(repo);
    }
    sandbox.worktree("home/new", "feature");
    fs::create_dir_all(sandbox.dir("home/new/src")).unwrap();
    fs::create_dir(sandbox.dir("home/plain")).unwrap();
    fs::create_dir_all(sandbox.dir("home/broken/.git")).unwrap();
    symlink(sandbox.dir("home/new"), sandbox.dir("home/link")).unwrap();
    // The ones visited more often come first.
    for folder in ["other", "other", "other", "new", "new", "link"] {
        sandbox.visit(&format!("home/{folder}"));
    }
    for folder in [
        "new/src",
        "new/.git",
        "new.feature",
        "plain",
        "broken",
        "moira",
    ] {
        sandbox.visit(&format!("home/{folder}"));
    }

    let run = sandbox.moira_in("home/moira", &["list", "--json"]);

    let (other, new) = (sandbox.path("home/other"), sandbox.path("home/new"));
    assert_eq!(
        run.json(),
        json!({
            "projects": [project(&sandbox, "moira", "home/moira")],
            "sources": [],
            "folders": [{"name": "other", "path": other}, {"name": "new", "path": new}],
        })
    );
    assert_eq!(run.stderr, "");
    // Listing them doesn't make them Projects.
    assert_eq!(sandbox.state_of("home/new"), Value::Null);

    let path = sandbox.path("home/moira");
    let run = sandbox.moira(&["list"]);
    assert_eq!(
        run.stdout,
        format!("moira  main  {path}\n(no Project)  {other}\n(no Project)  {new}\n")
    );

    let run = sandbox.moira(&["list", "--json", "--project", "moira"]);
    assert_eq!(run.json()["folders"], json!([]));
}

#[test]
fn without_zoxide_there_are_no_folders() {
    let mut sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.keep_only_needed_tools();

    let run = sandbox.moira_in("home/moira", &["list", "--json"]);

    let expected = project(&sandbox, "moira", "home/moira");
    assert_eq!(
        run.json(),
        json!({"projects": [expected], "sources": [], "folders": []})
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

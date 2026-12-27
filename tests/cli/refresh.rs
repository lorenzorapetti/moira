//! `moira refresh`, and the Issues it leaves in `moira list`.

use std::fs::{self, File};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::http::{Orbit, fixture};
use crate::sandbox::{self, Run, Sandbox, failure, now, sandbox};

/// Adds a Project in this folder of `home`, bound to a project of the same Orbit.
pub fn add_project(sandbox: &Sandbox, name: &str, key: &str) {
    let folder = format!("home/{name}");
    sandbox.repo(&folder);
    sandbox.moira_in(&folder, &["list"]);
    let file = sandbox.dir("config/moira/config.toml");
    let config = fs::read_to_string(&file).unwrap();
    let path = sandbox.path(&folder);
    let binding = format!("[project.{path:?}]\naccount = \"lab\"\nscope = [{key:?}]\n");
    fs::write(&file, config + &binding).unwrap();
}

fn assert_refreshed(run: &Run) {
    sandbox::assert_refreshed(run, "orbit", &[]);
}

/// `moira list --json` without the facts about Issues. It never has to ask Orbit.
fn list(sandbox: &Sandbox, orbit: &Orbit) -> Value {
    orbit.server.take_requests();
    let run = sandbox.moira(&["list", "--json"]);
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
    assert!(orbit.server.take_requests().is_empty());
    sandbox::without_facts(run.json())
}

fn issue(key: &str, title: &str, state: &str, category: &str, kind: &str) -> Value {
    let number: u32 = key.strip_prefix("MOIRA-").unwrap().parse().unwrap();
    let id = format!("01a00000-0000-7000-8000-{:012}", 100 + number);
    json!({
        "key": key,
        "title": title,
        "url": format!(
            "https://orbit.example.com/tasks/{id}?workspace=01a00000-0000-7000-8000-000000000001"
        ),
        "state": state,
        "category": category,
        "kind": kind,
    })
}

/// My two Issues that aren't done or cancelled, in Orbit's order, with the mapping of the sandbox's config.
fn my_issues() -> Value {
    json!([
        issue("MOIRA-9", "Write the guide", "Todo", "Open", "open"),
        issue(
            "MOIRA-6",
            "Domain model",
            "In Progress",
            "Review",
            "started"
        ),
    ])
}

#[test]
fn refresh_fetches_my_issues_that_are_not_done_for_list() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let before = list(&sandbox, &orbit);
    assert_eq!(before["projects"][0]["issues"], json!([]));
    assert_eq!(
        before["sources"],
        json!([{
            "role": "tracker",
            "name": "lab",
            "kind": "orbit",
            "age": null,
            "never_fetched": ["moira"],
            "error": null,
        }])
    );

    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));

    for request in orbit.server.take_requests() {
        assert_eq!(request.authorization.as_deref(), Some("Bearer orbit_test"));
    }
    let after = list(&sandbox, &orbit);
    assert_eq!(after["projects"][0]["issues"], my_issues());
    let source = &after["sources"][0];
    assert!(source["age"].as_u64().unwrap() < 60, "{source}");
    assert_eq!(source["error"], Value::Null);
}

#[test]
fn refresh_fetches_the_issues_of_worktrees_too() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    for branch in ["feature", "moira-6-model", "other"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.moira_in("home/moira.feature", &["link", "MOIRA-3"]);

    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));

    // MOIRA-6 came with my Issues, so only the other one is read alone.
    let paths = orbit.server.take_paths();
    assert!(paths.contains(&Orbit::issue("MOIRA-3")), "{paths:?}");
    assert!(!paths.contains(&Orbit::issue("MOIRA-6")), "{paths:?}");

    let mut stored = issue("MOIRA-3", "Research the API", "Done", "Done", "done");
    stored["guess"] = json!(false);
    stored["shared"] = json!(false);
    let mut guess = my_issues()[1].clone();
    guess["guess"] = json!(true);
    guess["shared"] = json!(false);
    let project = &list(&sandbox, &orbit)["projects"][0];
    let found: Vec<&Value> = (0..3)
        .map(|at| &project["worktrees"][at]["issue"])
        .collect();
    assert_eq!(found, [&stored, &guess, &Value::Null]);
    // MOIRA-3 isn't mine.
    assert_eq!(project["issues"], my_issues());
}

#[test]
fn says_in_words_what_was_refreshed() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-6-model");
    let home = sandbox.path("home");

    let run = sandbox.moira(&["list"]);
    assert_eq!(
        run.stdout,
        format!(
            "\
moira  main  {home}/moira
  moira-6-model  {home}/moira.moira-6-model  MOIRA-6 (guess)
lab (Orbit)  never fetched, use moira refresh
"
        )
    );

    let run = sandbox.moira(&["refresh"]);
    assert_eq!(run.stdout, "lab (Orbit)  refreshed\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira(&["list"]);
    assert_eq!(
        run.stdout,
        format!(
            "\
moira  main  {home}/moira
  moira-6-model  {home}/moira.moira-6-model  MOIRA-6 (guess)  Domain model  In Progress (Review)
  (no Worktree)  MOIRA-9  Write the guide  Todo (Open)
lab (Orbit)  fetched just now
"
        )
    );
    assert_eq!(run.stderr, "");

    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    let run = sandbox.moira(&["refresh"]);
    assert_eq!(run.stdout, "");
    let reason = "Orbit rejected the token: The token is missing, wrong, expired or revoked.";
    assert_eq!(run.stderr, format!("error: lab (Orbit): {reason}\n"));
    assert_eq!(run.code, Some(1));
    let run = sandbox.moira(&["list"]);
    assert!(run.stdout.contains("MOIRA-9  Write the guide"), "{run:?}");
    assert_eq!(run.stderr, format!("warning: lab (Orbit): {reason}\n"));
    assert_eq!(run.code, Some(0));
}

#[test]
fn a_failure_keeps_the_old_issues_and_has_a_shared_kind() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));

    let mine = Orbit::mine();
    for (status, reply, kind, message) in [
        (401, "unauthorized", "auth", "Orbit rejected the token: "),
        (500, "rate_limited", "unavailable", "Orbit answered 500: "),
        // Only a change can be in conflict.
        (
            422,
            "validation_failed",
            "unavailable",
            "Orbit answered 422: ",
        ),
        (
            429,
            "rate_limited",
            "rate_limited",
            "Orbit allows no more requests for 30 s",
        ),
    ] {
        let reply = fixture(reply);
        let server = &orbit.server;
        server.reply_with(&mine, status, "Retry-After: 30\r\n", &reply);

        let failed = failure(&sandbox.moira(&["refresh", "--json"]));

        assert_eq!(failed.0, kind);
        assert!(failed.1.starts_with(message), "{failed:?}");
        let list = list(&sandbox, &orbit);
        assert_eq!(list["projects"][0]["issues"], my_issues());
        assert_eq!(list["projects"][0]["error"], Value::Null);
        assert!(list["sources"][0]["age"].is_u64());
        assert_eq!(
            list["sources"][0]["error"],
            json!({"kind": failed.0, "message": failed.1})
        );
        sandbox.time_passes(Duration::from_secs(30));
    }

    // The next success clears the error.
    orbit.server.reply(&mine, 200, &fixture("mine_1"));
    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));
    let list = list(&sandbox, &orbit);
    assert_eq!(list["sources"][0]["error"], Value::Null);
}

#[test]
fn what_is_no_orbit_is_unavailable() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    for (status, body) in [(200, "<html>"), (404, "<html>"), (302, "")] {
        orbit.server.reply(Orbit::ME, status, body);
        let (kind, message) = failure(&sandbox.moira(&["refresh", "--json"]));
        assert_eq!(kind, "unavailable", "{message}");
    }

    // Nobody listens on this port.
    sandbox.bind_to_orbit("home/moira", "http://127.0.0.1:1");
    let (kind, message) = failure(&sandbox.moira(&["refresh", "--json"]));
    assert_eq!(kind, "unavailable");
    assert!(message.starts_with("can't reach Orbit: "), "{message}");
}

#[test]
fn a_missing_token_is_only_the_sources_error() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    fs::remove_file(sandbox.dir("home/token")).unwrap();

    let (kind, message) = failure(&sandbox.moira(&["refresh", "--json"]));

    assert_eq!(kind, "auth");
    assert!(message.contains("can't read token_file"), "{message}");
    let list = list(&sandbox, &orbit);
    assert_eq!(list["sources"][0]["error"]["kind"], "auth");
    assert_eq!(list["projects"][0]["branch"], "main");
}

#[test]
fn an_issue_that_is_not_found_does_not_stop_the_others() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-404");
    orbit.fails(&Orbit::issue("MOIRA-404"), 404, "not_found");

    let run = sandbox.moira(&["refresh", "--json"]);

    let message = "Orbit has no Issue MOIRA-404, or the token has no access to it";
    let source = &run.json()["sources"][0];
    assert_eq!(source["error"], Value::Null);
    assert_eq!(source["warnings"], json!([message]));
    assert_eq!(run.code, Some(0));
    let list = list(&sandbox, &orbit);
    assert_eq!(list["projects"][0]["issues"], my_issues());
    assert_eq!(
        list["projects"][0]["worktrees"][0]["issue"],
        json!({
            "key": "MOIRA-404",
            "guess": true,
            "shared": false,
            "error": {"kind": "not_found", "message": message},
        })
    );
}

#[test]
fn a_scope_the_token_cannot_see_fails_only_its_own_project() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    add_project(&sandbox, "fates", "FATE");

    let failed = failure(&sandbox.moira(&["refresh", "--json"]));

    let message = "Orbit has no project FATE, or the token has no access to it";
    assert_eq!(failed, ("not_found".to_owned(), message.to_owned()));
    let all = list(&sandbox, &orbit);
    assert_eq!(all["projects"][0]["name"], "fates");
    assert_eq!(all["projects"][0]["issues"], json!([]));
    assert_eq!(all["projects"][1]["issues"], my_issues());
    assert!(all["sources"][0]["age"].is_u64());
    assert_eq!(all["sources"][0]["never_fetched"], json!(["fates"]));
    let run = sandbox.moira(&["list"]);
    let source = "lab (Orbit)  fetched just now, never for fates\n";
    assert!(run.stdout.ends_with(source), "{run:?}");

    // Alone, the other Project is fine.
    assert_refreshed(&sandbox.moira(&["refresh", "--project", "moira", "--json"]));
    let run = sandbox.moira(&["list", "--project", "moira", "--json"]);
    let source = run.json()["sources"][0].clone();
    assert!(source["age"].is_u64(), "{source}");
    assert_eq!(source["error"], Value::Null);
}

#[test]
fn every_project_that_failed_is_reported() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    add_project(&sandbox, "fates", "FATE");
    add_project(&sandbox, "omens", "OMEN");

    let (kind, message) = failure(&sandbox.moira(&["refresh", "--json"]));

    assert_eq!(kind, "not_found");
    let access = "or the token has no access to it";
    assert_eq!(
        message,
        format!("Orbit has no project FATE, {access}; Orbit has no project OMEN, {access}")
    );
    let list = list(&sandbox, &orbit);
    assert_eq!(list["sources"][0]["error"]["message"], message);
}

#[test]
fn an_issue_that_cannot_be_read_keeps_only_its_own_old_data() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-3-api");
    add_project(&sandbox, "other", "MOIRA");
    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));

    orbit.fails(&Orbit::issue("MOIRA-3"), 500, "rate_limited");
    let renamed = fixture("mine_1").replace("Write the guide", "Write it");
    orbit.server.reply(&Orbit::mine(), 200, &renamed);
    let failed = failure(&sandbox.moira(&["refresh", "--json"]));

    let message = "MOIRA-3: Orbit answered 500: Try again later.";
    assert_eq!(failed, ("unavailable".to_owned(), message.to_owned()));
    let list = list(&sandbox, &orbit);
    assert_eq!(list["sources"][0]["error"]["message"], message);
    let worktree = &list["projects"][0]["worktrees"][0];
    assert_eq!(worktree["issue"]["title"], "Research the API");
    // My Issues are new, also those of the Project after it.
    for project in [0, 1] {
        let title = &list["projects"][project]["issues"][0]["title"];
        assert_eq!(title, "Write it");
    }
}

#[test]
fn issues_are_not_asked_for_once_orbit_itself_fails() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    for number in 11..=19 {
        sandbox.worktree("home/moira", &format!("moira-{number}"));
        let path = Orbit::issue(&format!("MOIRA-{number}"));
        orbit.fails(&path, 500, "rate_limited");
    }

    let (_, message) = failure(&sandbox.moira(&["refresh", "--json"]));

    // Eight at a time.
    let paths = orbit.server.take_paths();
    assert!(paths.contains(&Orbit::issue("MOIRA-18")), "{paths:?}");
    assert!(!paths.contains(&Orbit::issue("MOIRA-19")), "{paths:?}");
    assert!(
        message.contains("MOIRA-19: Orbit answered 500"),
        "{message}"
    );
    assert_eq!(list(&sandbox, &orbit)["projects"][0]["issues"], my_issues());
}

#[test]
fn a_project_the_token_no_longer_sees_is_not_found() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);
    // moira still knows its ID.
    orbit.fails(&Orbit::mine(), 404, "not_found");

    let failed = failure(&sandbox.moira(&["refresh", "--json"]));

    let message = "Orbit has no project MOIRA, or the token has no access to it";
    assert_eq!(failed, ("not_found".to_owned(), message.to_owned()));

    // It could be what moira remembers, so the next refresh reads that again.
    orbit.server.take_requests();
    orbit.server.reply(&Orbit::mine(), 200, &fixture("mine_1"));
    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));
    assert!(orbit.server.take_paths().contains(&Orbit::ME.to_owned()));
}

/// Their names are only for the dashboard.
#[test]
fn labels_and_members_that_cannot_be_read_now_still_leave_the_issues() {
    let orbit = Orbit::start();
    orbit.server.reply(&Orbit::labels(), 500, "{}");
    orbit.server.reply(&Orbit::members(), 500, "{}");
    let sandbox = sandbox(&orbit);

    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));

    assert_eq!(list(&sandbox, &orbit)["projects"][0]["issues"], my_issues());
}

#[test]
fn a_token_that_cannot_read_labels_or_members_still_gets_the_issues() {
    let orbit = Orbit::start();
    orbit.fails(&Orbit::labels(), 404, "not_found");
    orbit.fails(&Orbit::members(), 403, "insufficient_scope");
    let sandbox = sandbox(&orbit);

    for _ in 0..2 {
        assert_refreshed(&sandbox.moira(&["refresh", "--json"]));
    }

    assert_eq!(list(&sandbox, &orbit)["projects"][0]["issues"], my_issues());
}

#[test]
fn labels_and_members_that_cannot_be_read_are_not_asked_for_at_every_refresh() {
    let orbit = Orbit::start();
    orbit.fails(&Orbit::labels(), 404, "not_found");
    orbit.fails(&Orbit::members(), 403, "insufficient_scope");
    let sandbox = sandbox(&orbit);
    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));
    orbit.server.take_paths();

    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));

    let paths = orbit.server.take_paths();
    assert!(!paths.contains(&Orbit::labels()), "{paths:?}");
    assert!(!paths.contains(&Orbit::members()), "{paths:?}");
}

#[test]
fn states_and_my_user_id_are_not_read_again() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);
    let paths = orbit.server.take_paths();
    let (labels, members) = (Orbit::labels(), Orbit::members());
    for path in [
        Orbit::ME,
        &Orbit::projects(),
        &Orbit::statuses(),
        &labels,
        &members,
    ] {
        assert_eq!(paths.iter().filter(|asked| *asked == path).count(), 1);
    }

    sandbox.moira(&["refresh"]);
    // The next cycle can have begun since then.
    let page_2 = format!("{}&cursor=page-2", Orbit::mine());
    let paths = [Orbit::cycles(), Orbit::mine(), page_2];
    assert_eq!(orbit.server.take_paths(), paths);

    // An unknown state is a reason to read them early.
    let old = "01a00000-0000-7000-8000-000000000011";
    let new = "01a00000-0000-7000-8000-000000000099";
    let renew = |name: &str| fixture(name).replace(old, new).replace("Todo", "Next");
    orbit.server.reply(&Orbit::mine(), 200, &renew("mine_1"));
    orbit
        .server
        .reply(&Orbit::statuses(), 200, &renew("statuses"));
    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));
    assert_eq!(orbit.server.take_paths().len(), 4);
    let list = list(&sandbox, &orbit);
    assert_eq!(list["projects"][0]["issues"][0]["state"], "Next");
}

#[test]
fn a_damaged_cache_counts_as_missing() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);
    let files = sandbox.source_files(".json");
    assert_eq!(files.len(), 1);
    fs::write(&files[0], "{\"projects\":").unwrap();

    let damaged = list(&sandbox, &orbit);
    assert_eq!(damaged["projects"][0]["issues"], json!([]));
    assert_eq!(damaged["sources"][0]["age"], Value::Null);

    assert_refreshed(&sandbox.moira(&["refresh", "--json"]));
    let list = list(&sandbox, &orbit);
    assert_eq!(list["projects"][0]["issues"], my_issues());
}

#[test]
fn issues_of_another_scope_or_server_are_not_shown() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);
    let file = sandbox.dir("config/moira/config.toml");
    let config = fs::read_to_string(&file).unwrap();

    for (old, new) in [
        ("\"MOIRA\"", "\"FATE\""),
        (orbit.server.url.as_str(), "https://orbit.example.com"),
    ] {
        fs::write(&file, config.replace(old, new)).unwrap();
        let list = list(&sandbox, &orbit);
        assert_eq!(list["projects"][0]["issues"], json!([]), "{new}");
        assert_eq!(list["sources"][0]["age"], Value::Null, "{new}");
    }
}

#[test]
fn a_cache_that_cannot_be_written_only_warns() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    fs::remove_dir_all(sandbox.dir("cache/moira")).unwrap();
    fs::write(sandbox.dir("cache/moira"), "").unwrap();

    let run = sandbox.moira(&["refresh", "--json"]);

    assert_eq!(run.json()["sources"][0]["error"], Value::Null);
    assert!(run.stderr.contains("warning: can't cache "), "{run:?}");
    assert_eq!(run.code, Some(0));
}

#[test]
fn refresh_waits_for_the_one_already_running() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.moira(&["refresh"]);
    let lock = File::open(&sandbox.source_files(".refresh.lock")[0]).unwrap();
    lock.lock().unwrap();
    orbit.server.take_requests();

    thread::scope(|scope| {
        let start = Instant::now();
        let refresh = scope.spawn(|| sandbox.moira(&["refresh", "--json"]));
        thread::sleep(Duration::from_millis(500));
        assert!(orbit.server.take_requests().is_empty());
        lock.unlock().unwrap();
        assert_refreshed(&refresh.join().unwrap());
        assert!(start.elapsed() >= Duration::from_millis(500));
    });
}

/// The one it waited for can have begun later, but this one asks last.
#[test]
fn a_refresh_that_waited_fetches_the_newest() {
    let orbit = Orbit::start();
    orbit.has_issue_3();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "feature");
    sandbox.moira(&["refresh"]);
    let lock = File::open(&sandbox.source_files(".refresh.lock")[0]).unwrap();
    lock.lock().unwrap();

    thread::scope(|scope| {
        let refresh = scope.spawn(|| sandbox.moira(&["refresh", "--json"]));
        thread::sleep(Duration::from_millis(500));
        // What the other one leaves, and a link made in the meantime.
        let file = &sandbox.source_files(".json")[0];
        let mut cache: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        let now = json!(now());
        cache["projects"][sandbox.path("home/moira")]["at"] = now.clone();
        cache["issues"]["MOIRA-9"]["at"] = now;
        cache["issues"]["MOIRA-9"]["issue"]["Ok"]["title"] = json!("Old");
        fs::write(file, cache.to_string()).unwrap();
        sandbox.moira_in("home/moira.feature", &["link", "MOIRA-3"]);
        thread::sleep(Duration::from_millis(5));
        lock.unlock().unwrap();
        assert_refreshed(&refresh.join().unwrap());
    });

    let project = &list(&sandbox, &orbit)["projects"][0];
    assert_eq!(project["issues"], my_issues());
    let linked = &project["worktrees"][0]["issue"];
    assert_eq!(linked["title"], "Research the API");
}

#[test]
fn refresh_never_writes_the_state() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    let state = fs::read(sandbox.dir("state/moira/state.json")).unwrap();
    // It isn't a Project yet, and refresh doesn't make it one.
    sandbox.repo("home/new");

    assert_refreshed(&sandbox.moira_in("home/new", &["refresh", "--json"]));

    assert_eq!(
        fs::read(sandbox.dir("state/moira/state.json")).unwrap(),
        state
    );
}

#[test]
fn without_a_tracker_there_is_nothing_to_refresh() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.moira_in("home/moira", &["list"]);

    let run = sandbox.moira(&["refresh", "--json"]);
    assert_eq!(run.json(), json!({"sources": []}));
    assert_eq!(run.code, Some(0));

    let run = sandbox.moira(&["refresh"]);
    assert_eq!(
        run.stdout,
        "No Project has a Tracker or a Forge moira can read.\n"
    );

    let run = sandbox.moira(&["refresh", "--project", "nowhere", "--json"]);
    assert_eq!(run.json()["error"]["kind"], "not_a_project");
    assert_eq!(run.code, Some(1));
}

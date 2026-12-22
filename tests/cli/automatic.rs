//! When moira refreshes by itself, and how it leaves a source alone.

use std::fs::{self, File};
use std::io::Read;
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::http::{Github, Linear, Orbit, fixture};
use crate::refresh::add_project;
use crate::sandbox::{Run, Sandbox, assert_refreshed, failure, listed, now, refresh, sandbox};
use crate::{forge, github, linear};

const MINUTE: Duration = Duration::from_secs(60);

/// The refresh `moira list` starts, but waiting for it.
fn refresh_if_old(sandbox: &Sandbox) -> Run {
    sandbox.moira(&["refresh", "--if-old", "--json"])
}

/// An automatic refresh has nothing to do now.
fn assert_idle(sandbox: &Sandbox) {
    let run = refresh_if_old(sandbox);
    assert_eq!(run.json(), json!({"sources": []}));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

/// Waits until this is true, which it has to be soon.
fn wait_until(is_true: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_true() {
        assert!(start.elapsed() < Duration::from_secs(20), "it never came");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until no refresh runs any more.
fn wait_for_refresh(sandbox: &Sandbox) {
    for file in sandbox.source_files(".refresh.lock") {
        File::open(file).unwrap().lock().unwrap();
    }
}

#[test]
fn list_starts_a_refresh_of_what_is_old() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.refresh_every("60s");

    // It says what it knows, and only then has it fetched.
    let run = sandbox.moira(&["list"]);
    let source = "lab (Orbit)  never fetched, moira is fetching it now\n";
    assert!(run.stdout.ends_with(source), "{run:?}");
    let keys = || {
        let issues = listed(&sandbox)["issues"].clone();
        let issues = issues.as_array().unwrap().iter();
        issues.map(|issue| issue["key"].clone()).collect::<Vec<_>>()
    };
    wait_until(|| keys() == ["MOIRA-9", "MOIRA-6"]);
    wait_for_refresh(&sandbox);

    // By now it is new.
    orbit.server.take_requests();
    sandbox.moira(&["list"]);
    assert_idle(&sandbox);
    assert!(orbit.server.take_requests().is_empty());

    sandbox.time_passes(MINUTE);
    sandbox.moira(&["list", "--project", "moira"]);
    wait_until(|| orbit.server.take_paths().contains(&Orbit::mine()));
    wait_for_refresh(&sandbox);
}

/// Rex waits for the end of the output, and stops what is left of the session.
#[test]
fn the_refresh_list_starts_is_on_its_own() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    // It takes requests but never answers.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    sandbox.bind_to_orbit("home/moira", &url);
    sandbox.refresh_every("60s");

    let start = Instant::now();
    assert_eq!(sandbox.moira(&["list"]).code, Some(0));
    assert!(start.elapsed() < Duration::from_secs(5));

    let (mut request, _) = silent.accept().unwrap();
    let home = format!("HOME={}", sandbox.path("home"));
    let refresh = fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|id| {
            let read = |file| fs::read(format!("/proc/{id}/{file}")).unwrap_or_default();
            let environment = String::from_utf8_lossy(&read("environ")).into_owned();
            let command = String::from_utf8_lossy(&read("cmdline")).into_owned();
            environment.split('\0').any(|variable| variable == home) && command.contains("--if-old")
        })
        .expect("the refresh is running");
    let stat = fs::read_to_string(format!("/proc/{refresh}/stat")).unwrap();
    // After the name: the state, the parent, the process group and the session.
    let session = stat.rsplit_once(") ").unwrap().1.split(' ').nth(3);
    assert_eq!(session, Some(refresh.as_str()));
    let folder = fs::read_link(format!("/proc/{refresh}/cwd")).unwrap();
    assert_eq!(folder.to_str(), Some("/"));

    // Now it can't reach Orbit, and ends.
    let _ = request.read(&mut [0; 1024]);
    drop((request, silent));
    wait_for_refresh(&sandbox);
}

#[test]
fn an_automatic_refresh_skips_a_locked_source() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.refresh_every("60s");
    sandbox.time_passes(MINUTE);
    orbit.server.take_requests();
    let lock = File::open(&sandbox.source_files(".refresh.lock")[0]).unwrap();
    lock.lock().unwrap();

    assert_idle(&sandbox);
    assert!(orbit.server.take_requests().is_empty());

    lock.unlock().unwrap();
    assert_refreshed(&refresh_if_old(&sandbox), "orbit", &[]);
}

#[test]
fn a_typed_refresh_reuses_what_was_fetched_since() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-404");
    orbit.fails(&Orbit::issue("MOIRA-404"), 404, "not_found");
    refresh(&sandbox);
    let lock = File::open(&sandbox.source_files(".refresh.lock")[0]).unwrap();
    lock.lock().unwrap();
    orbit.server.take_requests();

    thread::scope(|scope| {
        let waiting = scope.spawn(|| refresh(&sandbox));
        thread::sleep(Duration::from_millis(500));
        // What the other one leaves.
        let file = &sandbox.source_files(".json")[0];
        let mut cache: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        cache["projects"][sandbox.path("home/moira")]["at"] = json!(now());
        fs::write(file, cache.to_string()).unwrap();
        thread::sleep(Duration::from_millis(5));
        lock.unlock().unwrap();
        let missing = "Orbit has no Issue MOIRA-404, or the token has no access to it";
        assert_refreshed(&waiting.join().unwrap(), "orbit", &[missing]);
    });

    assert!(orbit.server.take_requests().is_empty());
}

#[test]
fn a_rate_limit_also_holds_for_a_typed_refresh() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.refresh_every("60s");
    let reply = fixture("rate_limited");
    let server = &orbit.server;
    server.reply_with(&Orbit::mine(), 429, "Retry-After: 300\r\n", &reply);
    let failed = failure(&refresh_if_old(&sandbox));
    assert_eq!(failed.0, "rate_limited");
    server.reply(&Orbit::mine(), 200, &fixture("mine_1"));
    server.take_requests();

    sandbox.time_passes(4 * MINUTE);
    assert_idle(&sandbox);
    let (kind, message) = failure(&refresh(&sandbox));
    assert_eq!(kind, "rate_limited");
    let wait = message.strip_prefix("Orbit allows no more requests for ");
    let wait = wait.and_then(|wait| wait.strip_suffix(" s"));
    let wait: u64 = wait.expect(&message).parse().unwrap();
    assert!((30..=60).contains(&wait), "{message}");
    assert!(server.take_requests().is_empty());

    sandbox.time_passes(MINUTE);
    assert_refreshed(&refresh_if_old(&sandbox), "orbit", &[]);
}

/// Whoever hears of a rate limit first, it holds for everyone.
#[test]
fn a_rate_limit_is_shared_with_start_and_open() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let sandbox = sandbox(&orbit);
    sandbox.refresh_every("60s");
    refresh(&sandbox);
    let server = &orbit.server;
    let path = Orbit::issue("MOIRA-9");
    let issue = Orbit::issue_9("Todo", &[]).to_string();
    let limited = fixture("rate_limited");
    let start = || sandbox.moira_in("home/moira", &["start", "MOIRA-9", "--json"]);
    let open = || sandbox.moira_in("home/moira", &["open", "MOIRA-9", "--json"]);
    for (run, is_start) in [(&start as &dyn Fn() -> Run, true), (&open, false)] {
        server.reply_with(&path, 429, "Retry-After: 300\r\n", &limited);
        assert_eq!(run().code, Some(1));
        server.reply(&path, 200, &issue);
        server.take_requests();

        sandbox.time_passes(MINUTE);
        assert_idle(&sandbox);
        assert_eq!(failure(&refresh(&sandbox)).0, "rate_limited");
        assert_eq!(start().json()["writes"][0]["error_kind"], "rate_limited");
        assert_eq!(open().json()["error"]["kind"], "rate_limited");
        assert!(server.take_requests().is_empty(), "{is_start}");
        sandbox.time_passes(4 * MINUTE);
    }
}

/// Opening a new Issue asks Linear twice.
#[test]
fn a_rate_limit_on_the_suggested_branch_is_shared_too() {
    let linear = Linear::start();
    linear.replies("Issue", "issue_12");
    let sandbox = linear::sandbox(&linear);
    let limited = Linear::fixture("rate_limited").to_string();
    let operation = Linear::operation("SuggestedBranch");
    let headers = "Retry-After: 300\r\n";
    linear.server.reply_with(&operation, 429, headers, &limited);

    let run = sandbox.moira_in("home/moira", &["open", "ENG-12", "--json"]);
    assert_eq!(run.json()["error"]["kind"], "rate_limited", "{run:?}");
    assert_eq!(linear.take_variables("SuggestedBranch").len(), 1);

    assert_eq!(failure(&refresh(&sandbox)).0, "rate_limited");
}

/// Linear refuses a request that is more work than what is left, and then only its
/// budgets say for how long.
#[test]
fn too_little_left_for_a_request_is_a_rate_limit_until_the_reset() {
    let linear = Linear::start();
    let sandbox = linear::sandbox(&linear);
    let headers = format!(
        "X-RateLimit-Complexity-Limit: 3000000\r\nX-RateLimit-Complexity-Remaining: 200\r\n\
         X-RateLimit-Complexity-Reset: {}\r\n",
        now() + 30 * 60 * 1000
    );
    let limited = Linear::fixture("rate_limited").to_string();
    let operation = Linear::operation("Issues");
    linear
        .server
        .reply_with(&operation, 400, &headers, &limited);
    assert_eq!(failure(&refresh(&sandbox)).0, "rate_limited");
    linear.replies("Issues", "mine");

    sandbox.time_passes(29 * MINUTE);
    assert_eq!(failure(&refresh(&sandbox)).0, "rate_limited");
    sandbox.time_passes(MINUTE);
    assert_refreshed(&refresh(&sandbox), "linear", &[]);
}

/// The token is fine for everything else.
#[test]
fn one_forbidden_or_broken_issue_does_not_stop_the_source() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.worktree("home/moira", "moira-3-api");
    sandbox.refresh_every("60s");
    for (status, reply, kind) in [
        (403, "insufficient_scope", "auth"),
        (500, "rate_limited", "unavailable"),
    ] {
        orbit.fails(&Orbit::issue("MOIRA-3"), status, reply);
        for _ in 0..3 {
            assert_eq!(failure(&refresh_if_old(&sandbox)).0, kind);
            sandbox.time_passes(MINUTE);
        }
    }
}

/// My Issues came, but none of the others did.
#[test]
fn an_outage_halfway_is_waited_out_too() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.refresh_every("60s");
    for (branch, key) in [("moira-3-api", "MOIRA-3"), ("moira-4-ui", "MOIRA-4")] {
        sandbox.worktree("home/moira", branch);
        orbit.fails(&Orbit::issue(key), 500, "rate_limited");
    }

    for _ in 0..2 {
        assert_eq!(failure(&refresh_if_old(&sandbox)).0, "unavailable");
        sandbox.time_passes(MINUTE);
    }
    // The second wait is 2 minutes.
    assert_idle(&sandbox);
}

#[test]
fn what_is_the_oldest_is_fetched_first() {
    let github = Github::start();
    let sandbox = github::sandbox(&github);
    github::add_project_without_scope(&sandbox, "alone");
    let origin = "git@127.0.0.1:acme/alone.git";
    sandbox.run_in("home/alone", "git", &["remote", "add", "origin", origin]);
    let order = || -> Vec<Value> {
        let asked = github.take_variables("Issues").into_iter();
        asked.map(|variables| variables["name"].clone()).collect()
    };
    refresh(&sandbox);
    assert_eq!(order(), ["alone", "shop"]);

    sandbox.time_passes(MINUTE);
    sandbox.moira(&["refresh", "--project", "alone"]);
    order();
    refresh(&sandbox);
    assert_eq!(order(), ["shop", "alone"]);
}

#[test]
fn an_unreachable_source_is_tried_less_often_unless_asked() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.refresh_every("60s");
    orbit.fails(&Orbit::mine(), 500, "rate_limited");

    assert_eq!(failure(&refresh_if_old(&sandbox)).0, "unavailable");
    for minutes in [1, 2, 4] {
        sandbox.time_passes((minutes - 1) * MINUTE + MINUTE / 2);
        assert_idle(&sandbox);
        sandbox.time_passes(MINUTE / 2);
        assert_eq!(failure(&refresh_if_old(&sandbox)).0, "unavailable");
    }

    orbit.server.reply(&Orbit::mine(), 200, &fixture("mine_1"));
    assert_idle(&sandbox);
    assert_refreshed(&refresh(&sandbox), "orbit", &[]);
}

#[test]
fn a_rejected_token_is_only_tried_again_by_a_typed_refresh() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.refresh_every("60s");
    orbit.fails(&Orbit::mine(), 401, "unauthorized");
    assert_eq!(failure(&refresh_if_old(&sandbox)).0, "auth");
    orbit.server.reply(&Orbit::mine(), 200, &fixture("mine_1"));

    sandbox.time_passes(100 * MINUTE);
    assert_idle(&sandbox);
    assert_refreshed(&refresh(&sandbox), "orbit", &[]);

    sandbox.time_passes(MINUTE);
    assert_refreshed(&refresh_if_old(&sandbox), "orbit", &[]);
}

/// Nobody rejected it, and the next process can have one.
#[test]
fn a_missing_token_is_looked_for_again() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    sandbox.refresh_every("60s");
    let token = sandbox.dir("home/token");
    fs::rename(&token, sandbox.dir("home/moved")).unwrap();
    assert_eq!(failure(&refresh_if_old(&sandbox)).0, "auth");
    assert_idle(&sandbox);

    fs::rename(sandbox.dir("home/moved"), &token).unwrap();
    sandbox.time_passes(MINUTE);
    assert_refreshed(&refresh_if_old(&sandbox), "orbit", &[]);
}

#[test]
fn the_last_tenth_of_a_budget_is_left_to_typed_refreshes() {
    let in_30_min = now() + 30 * 60 * 1000;
    let linear = Linear::start();
    let on_linear = linear::sandbox(&linear);
    let mine = Linear::fixture("mine").to_string();
    // The budget for how much work the requests are, in milliseconds.
    let complexity = |remaining: u32| {
        format!(
            "X-RateLimit-Requests-Limit: 2500\r\nX-RateLimit-Requests-Remaining: 2400\r\n\
             X-RateLimit-Requests-Reset: {in_30_min}\r\n\
             X-RateLimit-Complexity-Limit: 3000000\r\n\
             X-RateLimit-Complexity-Remaining: {remaining}\r\n\
             X-RateLimit-Complexity-Reset: {in_30_min}\r\n"
        )
    };
    let github = Github::start();
    let on_github = github::sandbox(&github);
    let issues = Github::fixture("mine").to_string();
    let points = |remaining: u32| {
        let reset = in_30_min / 1000;
        format!(
            "X-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: {remaining}\r\n\
             X-RateLimit-Reset: {reset}\r\n"
        )
    };
    for (server, sandbox, kind, path, reply, enough, low) in [
        (
            &linear.server,
            &on_linear,
            "linear",
            Linear::operation("Issues"),
            &mine,
            complexity(300_000),
            complexity(299_999),
        ),
        (
            &github.server,
            &on_github,
            "github",
            Github::operation("Issues"),
            &issues,
            points(500),
            points(499),
        ),
    ] {
        sandbox.refresh_every("60s");
        server.reply_with(&path, 200, &enough, reply);
        assert_refreshed(&refresh(sandbox), kind, &[]);
        sandbox.time_passes(MINUTE);
        server.reply_with(&path, 200, &low, reply);
        assert_refreshed(&refresh_if_old(sandbox), kind, &[]);

        sandbox.time_passes(20 * MINUTE);
        assert_idle(sandbox);
        let run = sandbox.moira(&["list"]);
        let warning = "little is left of its hourly budget, so for 10 min only moira refresh \
                       fetches from it\n";
        assert!(run.stderr.ends_with(warning), "{run:?}");
        assert_refreshed(&refresh(sandbox), kind, &[]);

        sandbox.time_passes(30 * MINUTE);
        assert_refreshed(&refresh_if_old(sandbox), kind, &[]);
    }
}

#[test]
fn the_interval_decides_what_is_old() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    refresh(&sandbox);
    sandbox.time_passes(9 * MINUTE);

    // The sandbox has it off.
    sandbox.time_passes(MINUTE / 2);
    assert_idle(&sandbox);
    sandbox.refresh_every("10m");
    assert_idle(&sandbox);
    sandbox.time_passes(MINUTE / 2);
    assert_refreshed(&refresh_if_old(&sandbox), "orbit", &[]);
}

#[test]
fn without_an_interval_list_starts_no_refresh() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);

    let run = sandbox.moira(&["list"]);

    let source = "lab (Orbit)  never fetched, use moira refresh\n";
    assert!(run.stdout.ends_with(source), "{run:?}");
    thread::sleep(Duration::from_millis(300));
    assert!(orbit.server.take_requests().is_empty());
}

#[test]
fn only_the_projects_that_are_old_are_fetched() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    add_project(&sandbox, "other", "MOIRA");
    refresh(&sandbox);
    sandbox.time_passes(MINUTE);
    sandbox.moira(&["refresh", "--project", "other"]);
    sandbox.refresh_every("60s");
    orbit.server.take_requests();

    assert_refreshed(&refresh_if_old(&sandbox), "orbit", &[]);

    let paths = orbit.server.take_paths();
    let lists = paths.iter().filter(|path| **path == Orbit::mine());
    assert_eq!(lists.count(), 1);
    assert_idle(&sandbox);
}

/// Otherwise each `moira list` would start a refresh.
#[test]
fn a_project_that_fails_is_not_tried_more_often_than_the_others() {
    let orbit = Orbit::start();
    let sandbox = sandbox(&orbit);
    add_project(&sandbox, "fates", "FATE");
    sandbox.refresh_every("60s");

    assert_eq!(failure(&refresh_if_old(&sandbox)).0, "not_found");
    assert_idle(&sandbox);
    sandbox.time_passes(MINUTE);
    assert_eq!(failure(&refresh_if_old(&sandbox)).0, "not_found");
}

#[test]
fn a_forge_is_left_alone_like_a_tracker() {
    let github = Github::start();
    let sandbox = forge::sandbox(&github);
    sandbox.refresh_every("60s");
    let path = Github::operation("PullRequests");
    let prs = Github::fixture("pull_requests").to_string();
    forge::assert_refreshed(&refresh_if_old(&sandbox));
    assert_idle(&sandbox);

    sandbox.time_passes(MINUTE);
    let limited = json!({"message": "You have exceeded a secondary rate limit."}).to_string();
    let wait = "Retry-After: 120\r\n";
    github.server.reply_with(&path, 403, wait, &limited);
    assert_eq!(failure(&refresh_if_old(&sandbox)).0, "rate_limited");
    github.server.reply(&path, 200, &prs);
    github.server.take_requests();
    assert_idle(&sandbox);
    assert_eq!(failure(&refresh(&sandbox)).0, "rate_limited");
    assert!(github.server.take_requests().is_empty());

    sandbox.time_passes(2 * MINUTE);
    forge::assert_refreshed(&refresh_if_old(&sandbox));
}

/// moira can't tell which PRs to look for.
#[test]
fn a_forge_is_not_tried_all_the_time_without_a_working_wt() {
    let github = Github::start();
    let mut sandbox = forge::sandbox(&github);
    sandbox.refresh_every("60s");
    sandbox.stub_wt_list("exit 1");
    fs::remove_dir_all(sandbox.dir("cache/moira")).unwrap();

    assert_eq!(failure(&refresh_if_old(&sandbox)).0, "wt_failed");
    let run = refresh_if_old(&sandbox);
    assert_eq!(run.json(), json!({"sources": []}));
}

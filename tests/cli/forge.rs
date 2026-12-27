//! The PRs of Worktrees and their checks, from the Forge.

use serde_json::{Value, json};

use crate::http::{Github, Orbit};
use crate::sandbox::{Run, Sandbox, failure, listed, refresh};

/// A sandbox with the repo `home/moira`, a Project without a Tracker whose
/// `origin` is `acme/shop` on this GitHub. It has a Worktree for each branch of
/// the recorded reply.
pub fn sandbox(github: &Github) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.config(&forge_config(&sandbox, &github.server.url));
    set_origin(&sandbox, "git@127.0.0.1:acme/shop.git");
    for branch in ["login", "rotate-keys", "unpushed"] {
        sandbox.worktree("home/moira", branch);
    }
    sandbox.moira_in("home/moira", &["list"]);
    sandbox
}

pub fn forge_config(sandbox: &Sandbox, url: &str) -> String {
    let token = sandbox.path("home/forge-token");
    std::fs::write(&token, "forge_test\n").unwrap();
    format!("[forge.\"127.0.0.1\"]\nbase_url = {url:?}\ntoken_file = {token:?}\n")
}

pub fn set_origin(sandbox: &Sandbox, url: &str) {
    sandbox.run_in("home/moira", "git", &["config", "remote.origin.url", url]);
}

pub fn assert_refreshed(run: &Run) {
    let source = json!({
        "role": "forge",
        "name": "127.0.0.1",
        "kind": "github",
        "error": null,
        "warnings": [],
    });
    assert_eq!(run.json(), json!({"sources": [source]}));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

/// The PR of the Worktree at this place, and how its lookup went.
fn pr(sandbox: &Sandbox, at: usize) -> (Value, Value) {
    let worktree = &listed(sandbox)["worktrees"][at];
    (worktree["pr"].clone(), worktree["pr_lookup"].clone())
}

fn done() -> Value {
    json!({"outcome": "done"})
}

#[test]
fn list_shows_the_pr_of_each_worktree_with_its_checks() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let never = json!({"outcome": "never"});
    assert_eq!(pr(&sandbox, 0), (Value::Null, never));
    assert!(github.server.take_requests().is_empty());

    assert_refreshed(&refresh(&sandbox));

    // One question for all branches.
    let requests = github.server.take_requests();
    assert_eq!(requests.len(), 1);
    let authorization = requests[0].authorization.as_deref();
    assert_eq!(authorization, Some("Bearer forge_test"));
    let variables = &requests[0].body["variables"];
    assert_eq!(variables["owner"], "acme");
    assert_eq!(variables["name"], "shop");
    assert_eq!(variables["open0"], "login");
    assert_eq!(variables["ended2"], "unpushed");
    let open = json!({
        "number": 51,
        "title": "Fix the login",
        "url": "https://github.com/acme/shop/pull/51",
        "state": "open",
        "draft": false,
        "base": "main",
        "head_commit": "5151515151515151515151515151515151515151",
        "reviews": "review_required",
        "mergeability": "mergeable",
        // One of them ran twice.
        "checks": {
            "state": "pending",
            "passed": 5,
            "failed": 0,
            "pending": 1,
            "cancelled": 0,
            "skipped": 1,
        },
    });
    assert_eq!(pr(&sandbox, 0), (open, done()));
    let merged = pr(&sandbox, 1).0;
    assert_eq!(merged["number"], 47);
    assert_eq!(merged["state"], "merged");
    assert_eq!(merged["reviews"], "approved");
    assert_eq!(merged["checks"]["state"], "passed");
    assert_eq!(pr(&sandbox, 2), (Value::Null, done()));
}

/// The recorded PR #51 with these changes.
pub fn pr_with(changes: &Value) -> Value {
    let reply = Github::fixture("pull_requests");
    let mut pr = reply["data"]["repository"]["open0"]["nodes"][0].clone();
    for (field, value) in changes.as_object().unwrap() {
        pr[field] = value.clone();
    }
    pr
}

/// The PRs of one branch, the newest first. With a cursor there are more.
pub fn page(prs: &[Value], next: Option<&str>) -> Value {
    json!({"nodes": prs, "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}})
}

/// GitHub's answer about the three branches of the sandbox, which are asked for
/// their open PRs and for the others.
pub fn reply(pages: [Value; 3]) -> Value {
    let mut split = json!({});
    for (at, page) in pages.into_iter().enumerate() {
        let prs = page["nodes"].as_array().unwrap().clone();
        let (open, ended): (Vec<Value>, Vec<Value>) =
            prs.into_iter().partition(|pr| pr["state"] == "OPEN");
        for (name, prs) in [("open", open), ("ended", ended)] {
            let page = json!({"nodes": prs, "pageInfo": page["pageInfo"]});
            split[format!("{name}{at}")] = page;
        }
    }
    answer(split)
}

/// The answer with these pages, by the name they have in the query.
fn answer(mut pages: Value) -> Value {
    pages["owner"] = json!({"login": "acme"});
    json!({"data": {"repository": pages}})
}

pub fn none() -> Value {
    page(&[], None)
}

#[test]
fn a_pr_of_a_fork_with_the_same_branch_is_ignored() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let fork = json!({"number": 60, "headRepositoryOwner": {"login": "stranger"}});
    let gone = json!({"number": 59, "headRepositoryOwner": null});
    // GitHub's logins ignore case.
    let own = json!({"number": 58, "headRepositoryOwner": {"login": "Acme"}});
    github.answers(
        "PullRequests",
        &reply([
            page(&[pr_with(&fork), pr_with(&gone), pr_with(&own)], None),
            page(&[pr_with(&fork)], None),
            none(),
        ]),
    );

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(pr(&sandbox, 0).0["number"], 58);
    assert_eq!(pr(&sandbox, 1), (Value::Null, done()));
}

#[test]
fn an_open_pr_wins_and_otherwise_the_newest() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let numbered = |number: u32, state: &str| pr_with(&json!({"number": number, "state": state}));
    github.answers(
        "PullRequests",
        &reply([
            page(
                &[
                    numbered(9, "CLOSED"),
                    numbered(8, "MERGED"),
                    numbered(7, "OPEN"),
                ],
                None,
            ),
            page(&[numbered(6, "CLOSED"), numbered(5, "MERGED")], None),
            none(),
        ]),
    );

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(pr(&sandbox, 0).0["number"], 7);
    let newest = pr(&sandbox, 1).0;
    assert_eq!(newest["number"], 6);
    assert_eq!(newest["state"], "closed");
}

#[test]
fn unknown_mergeability_is_no_conflict() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let mergeable = |value: &str| page(&[pr_with(&json!({"mergeable": value}))], None);
    let pages = ["UNKNOWN", "CONFLICTING", "SOMETHING_NEW"].map(mergeable);
    github.answers("PullRequests", &reply(pages));

    assert_refreshed(&refresh(&sandbox));

    for (at, expected) in ["unknown", "conflict", "unknown"].into_iter().enumerate() {
        assert_eq!(pr(&sandbox, at).0["mergeability"], expected);
    }
    let run = sandbox.moira(&["list"]);
    assert_eq!(run.stdout.matches("conflict").count(), 1, "{run:?}");
}

#[test]
fn a_draft_without_checks_and_reviews_has_neither() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let bare = json!({"isDraft": true, "reviewDecision": null, "statusCheckRollup": null});
    let pages = [page(&[pr_with(&bare)], None), none(), none()];
    github.answers("PullRequests", &reply(pages));

    assert_refreshed(&refresh(&sandbox));

    let found = pr(&sandbox, 0).0;
    assert_eq!(found["draft"], true);
    assert_eq!(found["reviews"], Value::Null);
    assert_eq!(found["checks"], Value::Null);
}

#[test]
fn a_failed_lookup_is_not_the_same_as_no_pr() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    assert_refreshed(&refresh(&sandbox));
    let known = pr(&sandbox, 0).0;
    let operation = Github::operation("PullRequests");
    let fine = Github::fixture("pull_requests").to_string();
    let broken = json!({"message": "Something went wrong"}).to_string();
    github.server.reply(&operation, 502, &broken);

    let failed = failure(&refresh(&sandbox));

    let message = "GitHub answered 502: Something went wrong";
    assert_eq!(failed, ("unavailable".to_owned(), message.to_owned()));
    let error = json!({"kind": "unavailable", "message": message});
    let lookup = json!({"outcome": "failed", "error": error});
    // What was known before is still there.
    assert_eq!(pr(&sandbox, 0), (known, lookup.clone()));
    assert_eq!(pr(&sandbox, 2), (Value::Null, lookup));
    let list = sandbox.moira(&["list", "--json"]).json();
    assert_eq!(list["sources"][0]["role"], "forge");
    assert_eq!(list["sources"][0]["error"], error);
    let run = sandbox.moira(&["list"]);
    let lines: Vec<&str> = run.stdout.lines().collect();
    let old = "  PR #51 open, review required, checks pending, not up to date";
    assert!(lines[1].ends_with(old), "{run:?}");
    assert!(lines[3].ends_with("  PR unknown"), "{run:?}");
    let warning = format!("warning: 127.0.0.1 (GitHub): {message}\n");
    assert_eq!(run.stderr, warning);

    github.server.reply(&operation, 200, &fine);
    assert_refreshed(&refresh(&sandbox));
    assert_eq!(pr(&sandbox, 2), (Value::Null, done()));
}

#[test]
fn list_describes_each_pr_in_words() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let home = sandbox.path("home");
    let run = sandbox.moira(&["list"]);
    assert_eq!(run.stdout.matches("  PR not fetched yet\n").count(), 3);

    let run = sandbox.moira(&["refresh"]);
    assert_eq!(run.stdout, "127.0.0.1 (GitHub)  refreshed\n");
    let run = sandbox.moira(&["list"]);

    assert_eq!(
        run.stdout,
        format!(
            "\
moira  main  {home}/moira
  login  {home}/moira.login  PR #51 open, review required, checks pending
  rotate-keys  {home}/moira.rotate-keys  PR #47 merged
  unpushed  {home}/moira.unpushed
127.0.0.1 (GitHub)  fetched just now
"
        )
    );
}

#[test]
fn a_pr_behind_those_of_many_forks_is_found() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let fork = pr_with(&json!({"headRepositoryOwner": {"login": "stranger"}}));
    let closed = pr_with(&json!({"number": 50, "state": "CLOSED"}));
    let operation = Github::operation("PullRequests");
    let once = |reply: &Value| {
        let server = &github.server;
        server.reply_once(&operation, 200, "", &reply.to_string());
    };
    // The one asked last comes first. Only searches that aren't over go on.
    let second = json!({
        "open0": page(&[pr_with(&json!({"number": 40}))], None),
        "open1": page(std::slice::from_ref(&fork), None),
    });
    once(&answer(second));
    once(&reply([
        // An open one can still come.
        page(&[fork.clone(), closed.clone()], Some("cursor-a")),
        page(&[closed], Some("cursor-b")),
        none(),
    ]));

    assert_refreshed(&refresh(&sandbox));

    let variables = &github.take_variables("PullRequests")[1];
    assert_eq!(variables["open0"], "login");
    assert_eq!(variables["open0After"], "cursor-a");
    assert_eq!(variables["open1"], "rotate-keys");
    assert_eq!(variables["open1After"], "cursor-b");
    for over in ["ended0", "ended1", "open2", "ended2"] {
        assert_eq!(variables[over], Value::Null);
    }
    assert_eq!(pr(&sandbox, 0).0["number"], 40);
    assert_eq!(pr(&sandbox, 1).0["number"], 50);
}

/// Such as `develop`, which is merged again and again.
#[test]
fn of_a_branch_with_many_merged_prs_only_the_newest_are_read() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let merged = pr_with(&json!({"number": 300, "state": "MERGED"}));
    let mut pages = reply([none(), none(), none()]);
    pages["data"]["repository"]["ended0"] = page(&[merged], Some("cursor"));
    github.answers("PullRequests", &pages);

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(github.take_variables("PullRequests").len(), 1);
    assert_eq!(pr(&sandbox, 0).0["number"], 300);
}

/// moira doesn't read the PRs of forks forever, and doesn't say "no PR" either.
#[test]
fn a_branch_name_too_many_forks_have_is_a_failed_lookup() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let fork = pr_with(&json!({"headRepositoryOwner": {"login": "stranger"}}));
    let pages = [page(&[fork], Some("cursor")), none(), none()];
    github.answers("PullRequests", &reply(pages));

    let (kind, message) = failure(&refresh(&sandbox));

    assert_eq!(kind, "unavailable");
    assert!(message.contains("a branch named login"), "{message}");
    assert_eq!(github.take_variables("PullRequests").len(), 5);
    assert_eq!(pr(&sandbox, 0).1["outcome"], "failed");
    assert_eq!(pr(&sandbox, 1).1, done());
}

#[test]
fn more_than_100_checks_are_read_page_by_page() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let mut recorded = Github::fixture("pull_requests");
    let pull_requests = &mut recorded["data"]["repository"];
    let rollup = &mut pull_requests["open0"]["nodes"][0]["statusCheckRollup"];
    rollup["contexts"]["pageInfo"] = json!({"hasNextPage": true, "endCursor": "cursor-100"});
    github.answers("PullRequests", &recorded);
    let failed =
        json!({"context": "last", "state": "FAILURE", "createdAt": "2026-12-22T13:14:24Z"});
    let rollup = json!({"contexts": page(&[failed], None)});
    let rest = json!({"pullRequest": {"statusCheckRollup": rollup}});
    github.answers("Checks", &json!({"data": {"repository": rest}}));

    assert_refreshed(&refresh(&sandbox));

    let variables = json!({
        "owner": "acme",
        "name": "shop",
        "number": 51,
        "after": "cursor-100",
    });
    assert_eq!(github.take_variables("Checks"), [variables]);
    let checks = pr(&sandbox, 0).0["checks"].clone();
    assert_eq!(checks["state"], "failed");
    assert_eq!(checks["failed"], 1);
    assert_eq!(checks["passed"], 5);
}

/// The two usual ways to work with a fork: `origin` is the fork and the config
/// names the repository, or only the branch is pushed to the fork.
#[test]
fn prs_from_my_fork_are_found() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let from = |owner: &str| {
        page(
            &[pr_with(&json!({"headRepositoryOwner": {"login": owner}}))],
            None,
        )
    };
    github.answers(
        "PullRequests",
        &reply([from("me"), from("me"), from("them")]),
    );
    let git = |args: &[&str]| sandbox.run_in("home/moira", "git", args);
    git(&["remote", "add", "fork", "https://127.0.0.1/me/shop.git"]);
    git(&["config", "branch.login.pushRemote", "fork"]);
    // As `gh pr checkout` leaves it.
    let theirs = "https://127.0.0.1/them/shop.git";
    git(&["config", "branch.unpushed.remote", theirs]);

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(pr(&sandbox, 0).0["number"], 51);
    assert_eq!(pr(&sandbox, 1), (Value::Null, done()));
    assert_eq!(pr(&sandbox, 2).0["number"], 51);

    set_origin(&sandbox, "git@127.0.0.1:me/shop.git");
    let config = forge_config(&sandbox, &github.server.url);
    let path = sandbox.path("home/moira");
    let project = format!("[project.{path:?}]\nforge = \"127.0.0.1/acme/shop\"\n");
    sandbox.config(&(config + &project));
    github.server.take_requests();

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(github.take_variables("PullRequests")[0]["owner"], "acme");
    assert_eq!(pr(&sandbox, 1).0["number"], 51);
}

/// The PR of each branch comes from the repository of this owner.
fn prs_from(owner: &str) -> [Value; 3] {
    let pr = pr_with(&json!({"headRepositoryOwner": {"login": owner}}));
    [0, 1, 2].map(|_| page(std::slice::from_ref(&pr), None))
}

/// A branch made from `upstream/main` tracks that, which says nothing about where
/// it is pushed.
#[test]
fn a_branch_that_only_tracks_its_base_is_looked_for_at_origin_too() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let git = |args: &[&str]| sandbox.run_in("home/moira", "git", args);
    let url = "https://127.0.0.1/upstream/shop.git";
    git(&["remote", "add", "upstream", url]);
    for branch in ["login", "rotate-keys"] {
        git(&["config", &format!("branch.{branch}.remote"), "upstream"]);
    }
    git(&["config", "branch.login.merge", "refs/heads/main"]);
    // This one is pushed there.
    git(&[
        "config",
        "branch.rotate-keys.merge",
        "refs/heads/rotate-keys",
    ]);
    github.answers("PullRequests", &reply(prs_from("acme")));

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(pr(&sandbox, 0).0["number"], 51);
    assert_eq!(pr(&sandbox, 1), (Value::Null, done()));
}

/// GitHub still finds a repository by its old name.
#[test]
fn prs_are_found_after_the_owner_was_renamed() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let mut renamed = reply(prs_from("acme-inc"));
    renamed["data"]["repository"]["owner"]["login"] = json!("acme-inc");
    github.answers("PullRequests", &renamed);

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(pr(&sandbox, 0).0["number"], 51);
}

#[test]
fn my_fork_behind_an_ssh_alias_is_known() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    set_origin(&sandbox, "git@github-work:me/shop.git");
    let config = forge_config(&sandbox, &github.server.url);
    let path = sandbox.path("home/moira");
    let project = format!("[project.{path:?}]\nforge = \"127.0.0.1/acme/shop\"\n");
    sandbox.config(&(config + &project));
    let [mine, _, _] = prs_from("me");
    let [_, own, _] = prs_from("acme");
    github.answers("PullRequests", &reply([mine, own, none()]));

    assert_refreshed(&refresh(&sandbox));

    assert_eq!(pr(&sandbox, 0).0["number"], 51);
    assert_eq!(pr(&sandbox, 1).0["number"], 51);
}

/// `git push` sends it there too, so its PR has that name.
#[test]
fn a_branch_pushed_under_another_name_is_looked_for_by_that() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let set = |key: &str, value: &str| {
        sandbox.run_in("home/moira", "git", &["config", key, value]);
    };
    set("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*");
    set("push.default", "upstream");
    set("branch.login.remote", "origin");
    set("branch.login.merge", "refs/heads/me/login");

    assert_refreshed(&refresh(&sandbox));

    let variables = &github.take_variables("PullRequests")[0];
    assert_eq!(variables["open0"], "me/login");
    assert_eq!(variables["open1"], "rotate-keys");
    assert_eq!(pr(&sandbox, 0).0["number"], 51);
}

/// Nothing was asked, so "refreshed" would be wrong.
#[test]
fn without_a_list_of_worktrees_the_refresh_fails() {
    let github = Github::start();
    let mut sandbox = sandbox(&github);
    std::fs::remove_dir_all(sandbox.dir("cache/moira/v1/wt-list")).unwrap();
    sandbox.stub_wt("broken");

    let failed = failure(&refresh(&sandbox));

    let message = "`wt --version` failed: wt: broken install";
    assert_eq!(failed, ("wt_failed".to_owned(), message.to_owned()));
    assert!(github.server.take_requests().is_empty());
}

#[test]
fn a_project_on_a_host_moira_does_not_know_has_no_forge() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    assert_refreshed(&refresh(&sandbox));
    github.server.take_requests();

    // The PRs of the repository before aren't those of this one.
    set_origin(&sandbox, "git@127.0.0.1:acme/other.git");
    assert_eq!(pr(&sandbox, 0), (Value::Null, json!({"outcome": "never"})));

    set_origin(&sandbox, "git@gitlab.example.com:acme/shop.git");
    let no_forge = json!({"outcome": "no_forge"});
    assert_eq!(pr(&sandbox, 0), (Value::Null, no_forge));
    assert_eq!(refresh(&sandbox).json(), json!({"sources": []}));
    assert!(github.server.take_requests().is_empty());
}

/// Nothing refreshes it any more, so it would make the Forge look old forever.
#[test]
fn a_missing_project_says_nothing_about_its_forge() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    let config = forge_config(&sandbox, &github.server.url);
    sandbox.repo("home/gone");
    let path = sandbox.path("home/gone");
    let project = format!("[project.{path:?}]\nforge = \"127.0.0.1/acme/shop\"\n");
    sandbox.config(&(config + &project));
    sandbox.moira_in("home/gone", &["list"]);
    std::fs::remove_dir_all(sandbox.dir("home/gone")).unwrap();

    assert_eq!(refresh(&sandbox).code, Some(0));

    let listed = sandbox.moira_in("home/moira", &["list", "--json"]).json();
    assert_eq!(listed["sources"][0]["name"], "127.0.0.1");
    assert_eq!(listed["sources"][0]["never_fetched"], json!([]));
    let gone = &listed["projects"][0];
    assert_eq!(gone["name"], "gone");
    assert_eq!(gone["missing"], true);
}

#[test]
fn the_prs_are_on_github_whatever_the_tracker() {
    let github = Github::start();
    let orbit = Orbit::start();
    let sandbox = sandbox(&github);
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    let tracker = sandbox.read_config();
    sandbox.config(&(tracker + &forge_config(&sandbox, &github.server.url)));
    orbit.fails(Orbit::ME, 401, "unauthorized");

    let run = refresh(&sandbox);

    // One can fail without the other.
    let sources = run.json()["sources"].clone();
    assert_eq!(sources[0]["role"], "tracker");
    assert_eq!(sources[0]["error"]["kind"], "auth");
    assert_eq!(sources[1]["role"], "forge");
    assert_eq!(sources[1]["error"], Value::Null);
    assert_eq!(run.code, Some(1));
    assert_eq!(pr(&sandbox, 0).0["number"], 51);
}

/// Adds the Project `alone`, before `moira` in the order of a refresh, with one
/// Worktree.
fn add_project(sandbox: &Sandbox) {
    sandbox.repo("home/alone");
    let origin = "git@127.0.0.1:acme/alone.git";
    sandbox.run_in("home/alone", "git", &["remote", "add", "origin", origin]);
    sandbox.worktree("home/alone", "feature");
    sandbox.moira_in("home/alone", &["list"]);
}

#[test]
fn only_a_failure_of_github_itself_stops_the_other_projects() {
    let github = Github::start();
    let sandbox = sandbox(&github);
    add_project(&sandbox);
    let operation = Github::operation("PullRequests");
    let missing = Github::fixture("no_repository").to_string();
    github.server.reply_once(&operation, 200, "", &missing);

    let failed = failure(&refresh(&sandbox));

    let message = "GitHub has no repository acme/alone, or the token has no access to it";
    assert_eq!(failed, ("not_found".to_owned(), message.to_owned()));
    assert_eq!(github.take_variables("PullRequests").len(), 2);
    let list = sandbox.moira(&["list", "--json"]).json();
    let outcome = |project: usize| {
        let worktree = &list["projects"][project]["worktrees"][0];
        worktree["pr_lookup"]["outcome"].clone()
    };
    assert_eq!([outcome(0), outcome(1)], ["failed", "done"]);
    assert_eq!(list["sources"][0]["never_fetched"], json!(["alone"]));

    let limited = json!({"message": "You have exceeded a secondary rate limit."});
    github.server.reply(&operation, 403, &limited.to_string());
    assert_eq!(failure(&refresh(&sandbox)).0, "rate_limited");
    assert_eq!(github.take_variables("PullRequests").len(), 1);
}

#[test]
fn without_worktrees_no_token_is_needed() {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    set_origin(&sandbox, "https://github.com/acme/shop.git");
    sandbox.moira_in("home/moira", &["list"]);
    let run = refresh(&sandbox);
    assert_eq!(run.json()["sources"][0]["name"], "github.com");
    assert_eq!(run.code, Some(0), "{run:?}");

    sandbox.worktree("home/moira", "feature");
    sandbox.reply("gh auth token --hostname github.com", "exit 1");
    let (kind, message) = failure(&refresh(&sandbox));
    assert_eq!(kind, "auth");
    assert!(message.contains("no token"), "{message}");
}

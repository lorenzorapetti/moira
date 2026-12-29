//! The Rex plugin, run by plain Lua 5.1 with a stand-in for Rex's `rex` global
//! (`tests/plugin/stand_in.lua`). It calls the real `moira`.

use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Stdio;

use serde_json::{Value, json};

use crate::http::Orbit;
use crate::sandbox::{Run, Sandbox, lookup, read_windows, refresh, share_the_scope};

const APP: &str = "client:app";

/// One run of an action, `moira_open` unless a test says otherwise. It starts as
/// the user pressing a key in the Rex app, in a pane inside the Project, which has
/// a living session.
pub struct Scenario {
    pub sandbox: Sandbox,
    pub action: &'static str,
    setup: String,
    pub ctx: Value,
    pub args: Value,
    pub answers: Vec<Value>,
    pub replies: Value,
}

/// What it left behind.
#[derive(Debug)]
pub struct Outcome {
    pub result: Value,
    pub error: Option<String>,
    /// Every call, question and queued action, in order.
    pub did: Vec<Value>,
    /// The plugins it registered in Rex.
    plugins: Value,
}

impl Outcome {
    /// The arguments of every call of this method.
    pub fn calls(&self, method: &str) -> Vec<&Value> {
        let calls = self.did.iter().filter(|did| did["call"] == method);
        calls.map(|did| &did["args"]).collect()
    }

    /// The questions in the palette.
    pub fn questions(&self) -> Vec<&Value> {
        self.did.iter().filter_map(|did| did.get("pick")).collect()
    }

    /// The questions for a text.
    fn inputs(&self) -> Vec<&Value> {
        self.did.iter().filter_map(|did| did.get("input")).collect()
    }

    /// The actions queued for the app that ran this one.
    pub fn queued(&self) -> Vec<&Value> {
        let queued = self.did.iter().filter(|did| did.get("queue").is_some());
        queued.collect()
    }

    pub fn error(&self) -> &str {
        self.error.as_deref().unwrap_or_else(|| panic!("{self:?}"))
    }
}

fn app(id: &str, connected_at: &str) -> Value {
    json!({"client_id": id, "connected_at": connected_at, "connection_state": "connected"})
}

impl Scenario {
    pub fn new() -> Self {
        let sandbox = Sandbox::new();
        sandbox.repo("home/moira");
        // Rex's own folder, which can be a repo too, such as one of dotfiles.
        sandbox.repo("home/rex");
        sandbox.rex_service("active");
        let bin = sandbox.dir("fakes/bin/moira");
        symlink(env!("CARGO_BIN_EXE_moira"), bin).expect("link moira");
        sandbox.reply("rex --autostart=false api call server.status", "echo '{}'");
        for window in ["window:new", "window:old"] {
            sandbox.rex_finds(&[(window, Some("session:a"))]);
        }
        for session in ["session:a", "session:b", "session:made"] {
            sandbox.rex_finds(&[(session, Some(session))]);
        }
        sandbox.rex_windows(&json!({}), &[]);
        let pwd = format!("file://host{}", sandbox.path("home/moira"));
        Self {
            sandbox,
            action: "moira_open",
            setup: "{}".to_owned(),
            ctx: json!({"session_id": "session:x", "block_id": "block:1", "client_id": APP}),
            args: json!({"target": "feature"}),
            answers: Vec::new(),
            replies: json!({
                "client.list": {"ok": {"clients": [app(APP, "2026-01-01T00:00:00Z")]}},
                "session.new_window": {"ok": {"window_id": "window:new", "block_ids": ["block:2"]}},
                "com.superlogical.terminal.pwd": {"ok": {"pwd": pwd}},
            }),
        }
    }

    /// The Project already has this session.
    pub fn with_session(self, id: &str) -> Self {
        let run = self.moira(&["session", "use", id]);
        assert_eq!(run.code, Some(0), "{run:?}");
        self
    }

    /// The action runs from `rex do`, which isn't an app.
    fn run_by_the_cli(mut self) -> Self {
        self.ctx = json!({"origin": "api", "client_id": "client:cli"});
        self.args["project"] = self.sandbox.path("home/moira").into();
        self.replies["client.perform"] = json!({"ok": {"performed_by": APP}});
        // It registered the Project before it handed off.
        self.moira(&["list"]);
        self
    }

    pub fn moira(&self, args: &[&str]) -> Run {
        self.sandbox.moira_in("home/moira", args)
    }

    fn worktree(&self) -> Value {
        let run = self.moira(&["list", "--json"]);
        run.json()["projects"][0]["worktrees"][0].clone()
    }

    pub fn run(&self) -> Outcome {
        let scenario = json!({
            "setup": self.setup,
            "action": self.action,
            "ctx": self.ctx,
            "args": self.args,
            "answers": self.answers,
            "replies": self.replies,
        });
        let mut lua = self
            .sandbox
            .command("lua")
            .current_dir(self.sandbox.dir("home/rex"))
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/plugin/stand_in.lua"
            ))
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/lua"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the suite needs Lua 5.1 with dkjson: run it in `devenv shell`");
        let mut stdin = lua.stdin.take().unwrap();
        stdin.write_all(scenario.to_string().as_bytes()).unwrap();
        drop(stdin);
        let run = Run::from(lua.wait_with_output().unwrap());
        assert_eq!(run.code, Some(0), "{run:?}");
        let outcome = run.json();
        Outcome {
            result: outcome["result"].clone(),
            error: outcome["error"].as_str().map(str::to_owned),
            did: outcome["did"].as_array().cloned().unwrap_or_default(),
            plugins: outcome["plugins"].clone(),
        }
    }
}

#[test]
fn opening_a_branch_makes_a_tab_with_the_users_layout_records_it_and_switches_to_it() {
    let mut scenario = Scenario::new().with_session("session:a");
    scenario.setup = r#"{ layout = function(wt)
        return rex.layout.vertical(0.7,
          rex.layout.block{ flavor = "editor", options = { cwd = wt.path } },
          rex.layout.block{ flavor = "about", options = wt })
      end }"#
        .to_owned();

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    let path = scenario.worktree()["path"].clone();
    let project_path = scenario.sandbox.path("home/moira");
    let about = json!({
        "project": "moira",
        "project_path": project_path,
        "branch": "feature",
        "path": path,
        "session_id": "session:a",
    });
    assert_eq!(
        outcome.calls("session.new_window"),
        [&json!({"session_id": "session:a", "layout": {"split": {
            "direction": "vertical",
            "ratio": 0.7,
            "before": {"block": {"flavor": "editor", "options": {"cwd": path}}},
            "after": {"block": {"flavor": "about", "options": about}},
        }}})]
    );
    assert_eq!(
        scenario.sandbox.state_of("home/moira"),
        json!({
            "session_id": "session:a",
            "worktrees": {"feature": {"tabs": ["window:new"]}},
        })
    );
    assert_eq!(
        outcome.queued(),
        [&json!({
            "queue": "session.select",
            "args": {"session_id": "session:a", "window_id": "window:new"},
        })]
    );
    assert_eq!(
        outcome.result,
        json!({
            "project": "moira",
            "project_path": project_path,
            "branch": "feature",
            "path": path,
            "session_id": "session:a",
            "window_id": "window:new",
        })
    );
}

#[test]
fn without_a_layout_the_tab_is_one_shell_in_the_worktree() {
    let scenario = Scenario::new().with_session("session:a");

    let outcome = scenario.run();

    let path = &scenario.worktree()["path"];
    assert_eq!(
        outcome.calls("session.new_window")[0]["layout"],
        json!({"block": {
            "flavor": "com.superlogical.terminal.shell",
            "options": {"cwd": path},
        }})
    );
}

#[test]
fn opening_again_goes_to_the_recorded_tab_where_it_is_now() {
    let scenario = Scenario::new().with_session("session:a");
    scenario.moira(&["tab", "record", "feature", "--window", "window:old"]);
    // The user moved it to another session since.
    scenario.sandbox.rex_finds(&[
        ("window:old", Some("session:b")),
        ("session:a", Some("session:a")),
    ]);

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert!(outcome.calls("session.new_window").is_empty());
    assert_eq!(
        outcome.queued(),
        [&json!({
            "queue": "session.select",
            "args": {"session_id": "session:b", "window_id": "window:old"},
        })]
    );
    assert_eq!(outcome.result["window_id"], "window:old");
}

#[test]
fn of_several_tabs_it_goes_to_the_one_used_last() {
    let scenario = Scenario::new().with_session("session:a");
    let sandbox = &scenario.sandbox;
    let a = Some("session:a");
    sandbox.rex_finds(&[("window:used", a), ("window:old", a)]);
    for window in ["window:old", "window:used"] {
        let run = scenario.moira(&["tab", "record", "feature", "--window", window]);
        assert_eq!(run.code, Some(0), "{run:?}");
    }
    sandbox.rex_finds(&[("window:old", a), ("window:used", a), ("session:a", a)]);
    assert_eq!(scenario.run().result["window_id"], "window:old");

    // What the daemon writes.
    let cache = sandbox.dir("cache/moira/v1");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("used-windows.json"), r#"["window:used"]"#).unwrap();
    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert!(outcome.calls("session.new_window").is_empty());
    assert_eq!(outcome.result["window_id"], "window:used");
}

#[test]
fn from_the_cli_the_app_connected_last_is_switched() {
    let mut scenario = Scenario::new().with_session("session:a").run_by_the_cli();
    let mut lost = app("client:lost", "2026-01-04T00:00:00Z");
    lost["connection_state"] = "lost".into();
    scenario.replies["client.list"] = json!({"ok": {"clients": [
        app(APP, "2026-01-01T00:00:00Z"),
        app("client:newest", "2026-01-03T00:00:00Z"),
        app("client:older", "2026-01-02T00:00:00Z"),
        lost,
    ]}});
    scenario.replies["client.perform"] = json!({"ok": {"performed_by": "client:newest"}});

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.calls("client.perform"),
        [&json!({
            "client_id": "client:newest",
            "action": "session.select",
            "args": {"session_id": "session:a", "window_id": "window:new"},
        })]
    );
    assert!(outcome.queued().is_empty());
    assert_eq!(outcome.result["warnings"], Value::Null);
}

#[test]
fn from_the_cli_the_app_the_user_likely_looks_at_is_switched() {
    let app_in = |id: &str, day: u8, transport: &str, sessions: &[&str]| {
        let mut app = app(id, &format!("2026-01-0{day}T00:00:00Z"));
        app["principal"] = json!({"transport": transport});
        app["session_ids"] = json!(sessions);
        app
    };
    let here = ["session:x", "session:b"];
    for (case, session, desktop, phone, expected) in [
        (
            "both show the session, and the phone connected last",
            Some("session:x"),
            app_in("client:desktop", 1, "unix", &here),
            app_in("client:phone", 2, "tailscale", &here),
            "client:desktop",
        ),
        (
            "only the phone shows the session",
            Some("session:x"),
            app_in("client:desktop", 2, "unix", &["session:b"]),
            app_in("client:phone", 1, "tailscale", &here),
            "client:phone",
        ),
        (
            "it ran outside a session",
            None,
            app_in("client:desktop", 1, "unix", &[]),
            app_in("client:phone", 2, "tailscale", &here),
            "client:desktop",
        ),
    ] {
        for apps in [[&desktop, &phone], [&phone, &desktop]] {
            let mut scenario = Scenario::new().with_session("session:a").run_by_the_cli();
            if let Some(session) = session {
                scenario.ctx["session_id"] = session.into();
            }
            scenario.replies["client.list"] = json!({"ok": {"clients": apps}});

            let outcome = scenario.run();

            assert_eq!(outcome.error, None, "{case}");
            let performed = outcome.calls("client.perform");
            assert_eq!(performed.len(), 1, "{case}");
            assert_eq!(performed[0]["client_id"], expected, "{case}");
        }
    }
}

#[test]
fn a_tab_no_app_switches_to_is_still_made_and_recorded() {
    for (apps, warning) in [
        (json!([]), "no Rex app is connected"),
        (
            json!([app(APP, "2026-01-01T00:00:00Z")]),
            "refused by the user (is Remote Control on in Rex's app?)",
        ),
    ] {
        let mut scenario = Scenario::new().with_session("session:a").run_by_the_cli();
        scenario.replies["client.list"] = json!({"ok": {"clients": apps}});
        scenario.replies["client.perform"] = json!({"err": "refused by the user"});

        let outcome = scenario.run();

        assert_eq!(outcome.error, None);
        assert_eq!(outcome.result["window_id"], "window:new");
        let warning = format!("the Tab is open, but the app couldn't switch to it: {warning}");
        assert_eq!(outcome.result["warnings"], json!([warning]));
        let state = scenario.sandbox.state_of("home/moira");
        assert_eq!(state["worktrees"]["feature"]["tabs"], json!(["window:new"]));
    }
}

#[test]
fn rexs_own_folder_never_becomes_a_project() {
    let mut scenario = Scenario::new().run_by_the_cli();
    scenario.replies["session.list"] = sessions();
    scenario.answers = vec!["session:a".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(scenario.sandbox.state_of("home/rex"), Value::Null);
}

#[test]
fn a_tab_that_cannot_be_recorded_is_an_error_the_user_sees() {
    let scenario = Scenario::new().with_session("session:a");
    scenario.sandbox.rex_finds(&[("window:new", None)]);

    let outcome = scenario.run();

    assert_eq!(
        outcome.error(),
        "moira: the Tab is open, but moira can't record it: Rex has no window window:new"
    );
}

/// What Rex answers about the sessions of this machine.
pub fn sessions() -> Value {
    json!({"ok": {"sessions": [
        {"session_id": "session:a", "label": "work"},
        {"session_id": "session:b", "label": "shared"},
    ]}})
}

#[test]
fn without_a_session_the_palette_asks_and_the_answer_is_recorded() {
    let mut scenario = Scenario::new();
    scenario.sandbox.repo("home/other");
    let run = scenario
        .sandbox
        .moira_in("home/other", &["session", "use", "session:b"]);
    assert_eq!(run.code, Some(0));
    scenario.replies["session.list"] = sessions();
    scenario.answers = vec!["session:a".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.questions(),
        [&json!({
            "title": "Session for moira",
            "placeholder": "Where its new Tabs open",
            "items": [
                {"id": "new", "title": "New session", "icon": "plus"},
                {"id": "session:a", "title": "work", "icon": "terminal"},
                {"id": "session:b", "title": "shared", "icon": "terminal", "detail": "used by other"},
            ],
        })]
    );
    assert_eq!(outcome.result["session_id"], "session:a");
    assert_eq!(
        scenario.sandbox.state_of("home/moira")["session_id"],
        "session:a"
    );
}

#[test]
fn the_only_session_in_the_project_is_used_without_asking() {
    let scenario = Scenario::new();
    let sandbox = &scenario.sandbox;
    let windows: [(&str, &str, &[&str]); 1] = [("window:1", "session:b", &["home/moira"])];
    sandbox.rex_windows(&json!({}), &windows);

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert!(outcome.questions().is_empty());
    assert_eq!(outcome.result["session_id"], "session:b");
    let state = scenario.sandbox.state_of("home/moira");
    assert_eq!(state["session_id"], "session:b");
}

#[test]
fn the_likely_sessions_come_first_in_the_question() {
    let mut scenario = Scenario::new();
    let windows: [(&str, &str, &[&str]); 2] = [
        ("window:1", "session:a", &["home/rex"]),
        ("window:2", "session:b", &["home/rex", "home/moira"]),
    ];
    scenario.sandbox.rex_windows(&json!({}), &windows);
    scenario.replies["session.list"] = sessions();
    scenario.answers = vec!["session:b".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    let items = outcome.questions()[0]["items"].as_array().unwrap();
    let ids: Vec<_> = items.iter().map(|item| &item["id"]).collect();
    assert_eq!(ids, ["session:b", "new", "session:a"]);
}

/// Such as when a script in Rex fails.
#[test]
fn the_palette_still_asks_when_the_sessions_cannot_be_compared() {
    let mut scenario = Scenario::new();
    let sandbox = &scenario.sandbox;
    sandbox.reply(&read_windows(&json!({})), "echo broken >&2; exit 1");
    scenario.replies["session.list"] = sessions();
    scenario.answers = vec!["session:a".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result["session_id"], "session:a");
}

#[test]
fn a_session_that_is_gone_is_asked_for_again() {
    let mut scenario = Scenario::new().with_session("session:a");
    scenario.sandbox.rex_finds(&[("session:a", None)]);
    scenario
        .sandbox
        .rex_finds(&[("session:b", Some("session:b")), ("session:a", None)]);
    scenario.replies["session.list"] = sessions();
    scenario.answers = vec!["session:b".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result["session_id"], "session:b");
    assert_eq!(
        scenario.sandbox.state_of("home/moira")["session_id"],
        "session:b"
    );
}

#[test]
fn a_new_session_is_named_after_the_project_and_holds_the_tab() {
    let mut scenario = Scenario::new();
    scenario.replies["session.list"] = sessions();
    scenario.replies["session.create"] = json!({"ok": {"session_id": "session:made"}});
    scenario.answers = vec!["new".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.calls("session.create"),
        [&json!({"label": "moira"})]
    );
    let windows = outcome.calls("session.new_window");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["session_id"], "session:made");
    assert!(outcome.calls("session.destroy").is_empty());
    assert_eq!(
        scenario.sandbox.state_of("home/moira"),
        json!({
            "session_id": "session:made",
            "worktrees": {"feature": {"tabs": ["window:new"]}},
        })
    );
}

#[test]
fn when_another_open_records_its_session_first_the_one_just_made_is_closed() {
    let mut scenario = Scenario::new();
    scenario.replies["session.list"] = sessions();
    scenario.replies["session.create"] = json!({"ok": {"session_id": "session:made"}});
    scenario.replies["session.destroy"] = json!({"ok": {}});
    scenario.answers = vec!["new".into()];
    // The other one does so while moira asks Rex about the new session.
    let found = json!({"results": [{
        "query": "session:made",
        "status": "resolved",
        "target": {"kind": "session", "session_id": "session:made", "label": "moira"},
    }]});
    let project = scenario.sandbox.path("home/moira");
    scenario.sandbox.reply(
        &lookup(&["session:made"]),
        &format!("moira session use session:a --project='{project}' >&2; echo '{found}'"),
    );

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.calls("session.destroy"),
        [&json!({"session_id": "session:made"})]
    );
    let windows = outcome.calls("session.new_window");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["session_id"], "session:a");
}

#[test]
fn cancelling_the_session_question_keeps_the_worktree_and_opens_nothing() {
    let mut scenario = Scenario::new();
    scenario.replies["session.list"] = sessions();
    scenario.answers = vec![json!({"none": "cancelled"})];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result, Value::Null);
    assert_eq!(scenario.worktree()["branch"], "feature");
    assert!(outcome.calls("session.create").is_empty());
    assert!(outcome.calls("session.new_window").is_empty());
    assert!(outcome.queued().is_empty());
    assert_eq!(scenario.sandbox.state_of("home/moira"), json!({}));
}

#[test]
fn a_question_nobody_can_answer_is_an_error() {
    let mut scenario = Scenario::new();
    scenario.replies["session.list"] = sessions();
    scenario.answers = vec![json!({"none": "no_client"})];

    let outcome = scenario.run();

    assert_eq!(
        outcome.error(),
        "moira: can't ask \"Session for moira\": no Rex app is connected"
    );
}

#[test]
fn unapproved_hooks_are_shown_and_run_or_skipped() {
    for (answer, ran) in [("run", true), ("skip", false)] {
        let mut scenario = Scenario::new().with_session("session:a");
        scenario
            .sandbox
            .project_hooks("home/moira", "pre-start = { setup = 'touch ran' }");
        scenario.answers = vec![answer.into()];

        let outcome = scenario.run();

        assert_eq!(outcome.error, None);
        assert_eq!(
            outcome.questions(),
            [&json!({
                "title": "Run this Project's hooks?",
                "placeholder": "Nobody approved them yet",
                "items": [
                    {
                        "id": "run",
                        "title": "Run them this time",
                        "subtitle": "pre-start setup: touch ran",
                        "icon": "terminal",
                    },
                    {"id": "skip", "title": "Skip every hook"},
                ],
            })]
        );
        assert_eq!(outcome.result["window_id"], "window:new");
        let path = scenario.worktree()["path"].clone();
        let file = Path::new(path.as_str().unwrap()).join("ran");
        assert_eq!(file.exists(), ran, "{answer}");
    }
}

#[test]
fn cancelling_the_hooks_question_makes_nothing() {
    let mut scenario = Scenario::new().with_session("session:a");
    scenario
        .sandbox
        .project_hooks("home/moira", "pre-start = { setup = 'touch ran' }");
    scenario.answers = vec![json!({"none": "cancelled"})];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result, Value::Null);
    assert_eq!(scenario.worktree(), Value::Null);
}

#[test]
fn without_a_target_the_palette_offers_the_branches_of_the_focused_panes_project() {
    let mut scenario = Scenario::new().with_session("session:a");
    let sandbox = &scenario.sandbox;
    sandbox.worktree("home/moira", "started");
    for reference in [
        "refs/heads/idle",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/idle",
        "refs/remotes/origin/team/theirs",
    ] {
        sandbox.run_in("home/moira", "git", &["update-ref", reference, "HEAD"]);
    }
    scenario.args = json!({});
    scenario.answers = vec!["team/theirs".into()];

    let outcome = scenario.run();

    // Not the main worktree's own branch, which can't have a Worktree.
    assert_eq!(
        outcome.questions(),
        [&json!({
            "title": "Open Worktree in moira",
            "placeholder": "Branch, or a name for a new one",
            "allow_other": true,
            "items": [
                {"id": "started", "title": "started", "icon": "folder", "detail": "Worktree"},
                {"id": "idle", "title": "idle", "icon": "branch"},
                {"id": "team/theirs", "title": "team/theirs", "icon": "branch", "detail": "origin"},
            ],
        })]
    );
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result["branch"], "team/theirs");
}

#[test]
fn a_branch_can_be_typed_in_the_palette() {
    let mut scenario = Scenario::new().with_session("session:a");
    scenario.args = json!({});
    scenario.answers = vec![json!({"text": " brand-new "})];
    let outcome = scenario.run();
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result["branch"], "brand-new");

    for nothing in [json!({"text": "  "}), json!({"none": "cancelled"})] {
        scenario.answers = vec![nothing];
        let outcome = scenario.run();
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.result, Value::Null);
        assert!(outcome.calls("session.new_window").is_empty());
    }
}

#[test]
fn a_protocol_mismatch_names_the_side_to_upgrade() {
    for (answer, advice) in [
        (
            r#"{"error":{"kind":"protocol_mismatch","message":"","protocol":0}}"#,
            "the plugin speaks protocol 1 and moira protocol 0: upgrade moira",
        ),
        (
            r#"{"error":{"kind":"protocol_mismatch","message":"","protocol":2}}"#,
            "the plugin speaks protocol 1 and moira protocol 2: upgrade the plugin, \
             or run `rex config reload` if you just did",
        ),
        (
            "",
            "the plugin and moira speak different protocols: upgrade the older one, \
             or run `rex config reload` if you just did",
        ),
    ] {
        let scenario = Scenario::new();
        let stub = scenario.sandbox.dir("fakes/bin/moira");
        fs::remove_file(&stub).unwrap();
        fs::write(&stub, format!("#!/bin/sh\necho '{answer}'\nexit 6\n")).unwrap();
        fs::set_permissions(&stub, Permissions::from_mode(0o755)).unwrap();

        let outcome = scenario.run();

        assert_eq!(outcome.error(), format!("moira: {advice}"));
    }
}

#[test]
fn what_goes_wrong_is_said_in_moiras_name() {
    let mut scenario = Scenario::new().with_session("session:a");
    scenario.args["target"] = "main".into();
    let path = scenario.sandbox.path("home/moira");
    assert_eq!(
        scenario.run().error(),
        format!("moira: main is checked out in the Project's main worktree, {path}")
    );

    let mut scenario = Scenario::new().with_session("session:a");
    scenario.setup = r#"{ bin = "/nowhere/moira" }"#.to_owned();
    assert_eq!(
        scenario.run().error(),
        "moira: can't run /nowhere/moira: /nowhere/moira: executable file not found in PATH"
    );

    let mut scenario = Scenario::new().with_session("session:a");
    scenario.setup = "{ layout = function() end }".to_owned();
    assert_eq!(
        scenario.run().error(),
        "moira: layout(wt) returned no layout"
    );

    let mut scenario = Scenario::new().with_session("session:a");
    scenario.replies["session.new_window"] = json!({"err": "too many windows"});
    assert_eq!(
        scenario.run().error(),
        "moira: can't make a Tab: too many windows"
    );
}

#[test]
fn a_pane_without_a_folder_and_a_session_elsewhere_are_errors() {
    let mut scenario = Scenario::new();
    scenario.ctx = json!({"client_id": APP});
    assert_eq!(
        scenario.run().error(),
        "moira: can't tell which Project you mean: the focused pane has no folder"
    );

    let mut scenario = Scenario::new();
    scenario.ctx["server"] = "studio".into();
    assert_eq!(
        scenario.run().error(),
        "moira: this session is on another machine, and moira only works with the local Rex"
    );
}

#[test]
fn a_failed_start_is_a_warning_and_the_tab_is_made() {
    let orbit = Orbit::start();
    orbit.has_issue_9_in("Todo", &[]);
    orbit.fails(&Orbit::change("MOIRA-9"), 403, "insufficient_scope");
    let mut scenario = Scenario::new().with_session("session:a");
    let url = &orbit.server.url;
    scenario.sandbox.bind_to_orbit("home/moira", url);
    scenario.args = json!({"target": "MOIRA-9"});

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result["window_id"], "window:new");
    let reason = "Orbit doesn't let the token do this: The token has no tasks:write.";
    assert_eq!(
        outcome.result["warnings"],
        json!([format!(
            "the Start of the Issue: move and assign failed: {reason}"
        )])
    );
}

#[test]
fn a_start_that_failed_in_part_says_which() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let mut scenario = Scenario::new().with_session("session:a");
    let url = &orbit.server.url;
    scenario.sandbox.bind_to_orbit("home/moira", url);
    let start_state = "start_state = \"Doing\"";
    scenario.sandbox.configure_start(start_state, "");
    scenario.args = json!({"target": "MOIRA-9"});

    let outcome = scenario.run();

    let reason = "the start_state Doing isn't a state of the Tracker with the kind started";
    assert_eq!(
        outcome.result["warnings"],
        json!([format!("the Start of the Issue: move failed: {reason}")])
    );
}

#[test]
fn no_start_opens_an_issue_without_a_start() {
    let orbit = Orbit::start();
    orbit.has_issue_9();
    let mut scenario = Scenario::new().with_session("session:a");
    let url = &orbit.server.url;
    scenario.sandbox.bind_to_orbit("home/moira", url);
    scenario.args = json!({"target": "MOIRA-9", "no_start": true});

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert!(orbit.take_changes().is_empty());
}

/// `home/moira` is bound to this Orbit, and its MOIRA-9 is in the cache.
fn scenario_with_issue_9(orbit: &Orbit) -> Scenario {
    orbit.has_issue_9();
    let mut scenario = Scenario::new().with_session("session:a");
    let url = &orbit.server.url;
    scenario.sandbox.bind_to_orbit("home/moira", url);
    assert_eq!(refresh(&scenario.sandbox).code, Some(0));
    let project = scenario.sandbox.path("home/moira");
    scenario.args = json!({
        "target": "MOIRA-9",
        "project": project,
        "projects": [project],
        "ask_branch": true,
    });
    scenario
}

/// As the dashboard opens an Issue.
#[test]
fn the_branch_of_an_issue_can_be_changed_before_it_is_made() {
    let orbit = Orbit::start();
    let mut scenario = scenario_with_issue_9(&orbit);
    scenario.answers = vec![" guide ".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.inputs(),
        [&json!({
            "title": "Branch for MOIRA-9 in moira",
            "placeholder": "Name of its branch",
            "value": "moira-9-write-the-guide",
            "confirm": "Open",
        })]
    );
    assert_eq!(outcome.result["branch"], "guide");
    assert_eq!(outcome.result["window_id"], "window:new");
    assert_eq!(scenario.worktree()["issue"]["key"], "MOIRA-9");
    // It has one now, so nothing is asked.
    scenario.answers.clear();
    scenario.sandbox.rex_finds(&[
        ("window:new", Some("session:a")),
        ("session:a", Some("session:a")),
    ]);
    let again = scenario.run();
    assert_eq!(again.error, None);
    assert!(again.inputs().is_empty());
    assert_eq!(again.result["branch"], "guide");
}

#[test]
fn cancelling_the_branch_question_makes_nothing() {
    let orbit = Orbit::start();
    let mut scenario = scenario_with_issue_9(&orbit);
    scenario.answers = vec![json!({"none": "cancelled"})];

    let outcome = scenario.run();

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.result, Value::Null);
    assert_eq!(scenario.worktree(), Value::Null);

    scenario.answers = vec![json!({"none": "no_client"})];
    assert_eq!(
        scenario.run().error(),
        "moira: can't ask \"Branch for MOIRA-9 in moira\": no Rex app is connected"
    );
}

#[test]
fn of_an_issue_that_projects_share_the_palette_asks_which() {
    let orbit = Orbit::start();
    let mut scenario = scenario_with_issue_9(&orbit);
    share_the_scope(&scenario.sandbox);
    let run = scenario
        .sandbox
        .moira_in("home/other", &["session", "use", "session:b"]);
    assert_eq!(run.code, Some(0), "{run:?}");
    let projects = ["home/moira", "home/other"].map(|folder| scenario.sandbox.path(folder));
    scenario.args["projects"] = json!(projects);
    scenario.answers = vec!["2".into(), "guide".into()];

    let outcome = scenario.run();

    assert_eq!(outcome.questions()[0]["title"], "Project for MOIRA-9");
    assert_eq!(outcome.inputs()[0]["title"], "Branch for MOIRA-9 in other");
    assert_eq!(outcome.result["project_path"], projects[1]);

    scenario.sandbox.run_in(
        "home/other",
        "wt",
        &["remove", "guide", "--foreground", "--yes"],
    );
    scenario.answers = vec![json!({"none": "cancelled"})];
    assert_eq!(scenario.run().result, Value::Null);
}

/// A tab with one terminal, which is 200 columns wide, and these other layers and blocks.
fn window(id: &str, blocks: &[Value], layers: &[Value]) -> Value {
    let mut all = vec![json!({
        "block_id": "block:1",
        "creator_name": "com.superlogical.terminal",
        "flavor": "com.superlogical.terminal.shell",
    })];
    all.extend_from_slice(blocks);
    let leaf = |block: &str| json!({"block_id": block, "rect": [0.0, 0.0, 0.5, 1.0]});
    let split = json!({
        "split_id": "split:1",
        "before": leaf("block:1"),
        "after": leaf("block:other"),
    });
    let layout = json!({"rect": [0.0, 0.0, 1.0, 1.0], "split": split});
    let mut every_layer = vec![json!({"kind": "tiled", "layout": layout, "blocks": all})];
    every_layer.extend_from_slice(layers);
    json!({"window_id": id, "layers": every_layer})
}

fn dashboard_block() -> Value {
    json!({
        "block_id": "block:dashboard",
        "creator_name": "dev.moira",
        "flavor": "dev.moira.dashboard",
    })
}

fn dashboard(args: Value, windows: &[Value]) -> Scenario {
    let mut scenario = Scenario::new();
    scenario.action = "moira_dashboard";
    scenario.args = args;
    let replies = &mut scenario.replies;
    replies["rex.session.view"] = json!({"ok": {"windows": windows}});
    for method in ["new_window", "new_layer", "new_split"] {
        replies[format!("rex.session.{method}")] = json!({"ok": {}});
    }
    // The terminal has half of the window.
    replies["block.method"] = json!({"ok": {"columns": 100, "rows": 50}});
    replies["block.close"] = json!({"ok": {}});
    scenario
}

fn dashboard_layout(view: &str) -> Value {
    json!({"block": {"flavor": "dev.moira.dashboard", "options": {"view": view}}})
}

#[test]
fn the_dashboard_opens_in_a_tab_and_is_there_once() {
    let outcome = dashboard(json!({}), &[window("window:1", &[], &[])]).run();
    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.calls("rex.session.new_window"),
        [&json!({"layout": dashboard_layout("inbox")})]
    );
    let plugin = json!({
        "name": "moira",
        "module": "moira.dashboard",
        "settings": {"bin": "moira"},
    });
    assert_eq!(outcome.plugins, json!([plugin]));

    let layer = json!({"kind": "tiled", "layout": {}, "blocks": [dashboard_block()]});
    let own = json!({"window_id": "window:2", "layers": [layer]});
    let outcome = dashboard(json!({}), &[window("window:1", &[], &[]), own]).run();
    assert_eq!(outcome.error, None);
    assert!(outcome.calls("rex.session.new_window").is_empty());
    let select = json!({"session_id": "session:x", "window_id": "window:2"});
    assert_eq!(outcome.queued()[0]["args"], select);
}

#[test]
fn the_dashboard_as_a_popup_closes_again() {
    let args = json!({"place": "popup", "view": "board"});
    // The Rail is in a split there.
    let split = window("window:1", &[dashboard_block()], &[]);
    let outcome = dashboard(args.clone(), &[split]).run();
    assert_eq!(outcome.error, None);
    let layers = outcome.calls("rex.session.new_layer");
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0]["layout"], dashboard_layout("board"));

    let layer = json!({"kind": "floating", "layout": {}, "blocks": [dashboard_block()]});
    let outcome = dashboard(args, &[window("window:1", &[], &[layer])]).run();
    assert!(outcome.calls("rex.session.new_layer").is_empty());
    let close = json!({"session_id": "session:x", "block_id": "block:dashboard"});
    assert_eq!(outcome.calls("block.close"), [&close]);
}

#[test]
fn the_dashboard_as_a_split_is_40_columns_of_the_rail() {
    let args = json!({"place": "split"});
    let outcome = dashboard(args.clone(), &[window("window:1", &[], &[])]).run();
    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.calls("rex.session.new_split"),
        [&json!({
            "anchor_id": "split:1",
            "direction": "horizontal",
            "side": "after",
            "ratio": 0.8,
            "focus": true,
            "layout": dashboard_layout("rail"),
        })]
    );

    let open = window("window:1", &[dashboard_block()], &[]);
    let outcome = dashboard(args, &[open]).run();
    assert!(outcome.calls("rex.session.new_split").is_empty());
    assert_eq!(outcome.calls("block.close").len(), 1);

    // One that has the tab for itself is no split.
    let layout = json!({"rect": [0.0, 0.0, 1.0, 1.0], "block_id": "block:dashboard"});
    let layer = json!({"kind": "tiled", "layout": layout, "blocks": [dashboard_block()]});
    let tab = json!({"window_id": "window:1", "layers": [layer]});
    let mut scenario = dashboard(json!({"place": "split"}), &[tab]);
    scenario.ctx["block_id"] = "block:dashboard".into();
    let outcome = scenario.run();
    assert_eq!(outcome.error, None);
    assert!(outcome.calls("block.close").is_empty());
    let split = outcome.calls("rex.session.new_split")[0];
    assert_eq!(split["anchor_id"], "block:dashboard");
}

#[test]
fn a_dashboard_that_cannot_open_says_why() {
    let windows = [window("window:1", &[], &[])];
    for (args, message) in [
        (
            json!({"view": "list"}),
            "there is no view list: use inbox, board, rail or cleanup",
        ),
        (
            json!({"place": "left"}),
            "the dashboard has no place left: use tab, popup or split",
        ),
    ] {
        let error = dashboard(args, &windows).run();
        assert_eq!(error.error(), format!("moira: {message}"));
    }
    let mut scenario = dashboard(json!({"place": "split"}), &windows);
    scenario.ctx = json!({"session_id": "session:x", "client_id": APP});
    assert_eq!(
        scenario.run().error(),
        "moira: a split opens next to a pane, and none is focused"
    );
}

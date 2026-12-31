use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::http::Orbit;

/// How the config of a sandbox ends, unless a test wants another interval: so
/// `moira list` starts no refresh that a test doesn't expect.
const NO_AUTOMATIC_REFRESH: &str = "\n[refresh]\ninterval = \"off\"\n";

/// The time as moira saves it, in milliseconds since 1970.
pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(since.as_millis()).unwrap()
}

/// A temporary home for one test. Programs run in it see none of the
/// developer's own files, tokens or `REX_*` variables. `gh`, `rex`, `systemctl`
/// and `xdg-open` are always fakes, which fail the test on a call it didn't prepare.
pub struct Sandbox {
    root: TempDir,
    path: String,
    stub_wt_version: Option<String>,
    stub_wt_list: Option<String>,
}

impl Sandbox {
    /// A sandbox with the real `wt` and git. Panics if either is missing.
    pub fn new() -> Self {
        let sandbox = Self::with_path(std::env::var("PATH").expect("PATH is set"));
        for tool in ["wt", "git"] {
            let found = sandbox.command(tool).arg("--version").output();
            assert!(
                found.is_ok_and(|output| output.status.success()),
                "the suite needs a working `{tool}` on PATH: run it in `devenv shell`"
            );
        }
        sandbox
    }

    fn with_path(path: String) -> Self {
        let root = TempDir::new().expect("create the sandbox");
        for dir in ["home", "config", "data", "state", "cache", "runtime"] {
            std::fs::create_dir(root.path().join(dir)).expect("create a sandbox folder");
        }
        let bin = root.path().join("fakes/bin");
        fs::create_dir_all(&bin).expect("create the folder of the fakes");
        fs::create_dir(root.path().join("fakes/replies")).expect("create the folder of replies");
        for program in ["gh", "rex", "systemctl", "xdg-open"] {
            let fake = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fakes/fake");
            symlink(fake, bin.join(program)).expect("link a fake");
        }
        let path = format!("{}:{path}", bin.display());
        let sandbox = Self {
            root,
            path,
            stub_wt_version: None,
            stub_wt_list: None,
        };
        sandbox.config("");
        sandbox
    }

    /// A sandbox whose `wt` only answers `--version`, with this version.
    pub fn with_stub_wt(version: &str) -> Self {
        let mut sandbox = Self::with_path(std::env::var("PATH").expect("PATH is set"));
        sandbox.stub_wt(version);
        sandbox
    }

    /// From now on, `wt` is the stub with this version.
    pub fn stub_wt(&mut self, version: &str) {
        let stubs = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/stubs");
        self.path = format!("{stubs}:{}", self.path);
        self.stub_wt_version = Some(version.to_owned());
    }

    /// From now on, `wt` is a supported one whose `list` runs this shell script.
    pub fn stub_wt_list(&mut self, script: &str) {
        self.stub_wt("0.84.0");
        self.stub_wt_list = Some(script.to_owned());
    }

    /// A sandbox with nothing but the fakes on PATH.
    pub fn without_wt() -> Self {
        Self::with_path(String::new())
    }

    /// From now on, there is no `systemctl` at all, as on a system without
    /// systemd.
    pub fn remove_systemctl(&mut self) {
        self.keep_only_needed_tools();
        fs::remove_file(self.dir("fakes/bin/systemctl")).expect("remove the fake systemctl");
    }

    /// From now on, PATH has only the fakes and what moira can't do without. So
    /// there is no `zoxide`.
    pub fn keep_only_needed_tools(&mut self) {
        let tools = self.dir("fakes/tools");
        fs::create_dir(&tools).expect("create the folder of the tools");
        for tool in ["cat", "git", "sh", "wt"] {
            let found = std::env::split_paths(&self.path)
                .map(|folder| folder.join(tool))
                .find(|file| file.exists())
                .unwrap_or_else(|| panic!("`{tool}` is on PATH"));
            symlink(found, tools.join(tool)).expect("link a tool");
        }
        self.path = format!("{}:{}", self.path("fakes/bin"), self.path("fakes/tools"));
    }

    /// Prepares the shell script that answers this call of `rex`, `systemctl` or
    /// `xdg-open`. It replaces the one from before.
    pub fn reply(&self, call: &str, script: &str) {
        let replies = self.dir("fakes/replies");
        let entries = fs::read_dir(&replies).expect("read the replies");
        let folders: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
        let folder = folders
            .iter()
            .find(|folder| fs::read_to_string(folder.join("call")).unwrap() == call)
            .cloned()
            .unwrap_or_else(|| replies.join(folders.len().to_string()));
        fs::create_dir_all(&folder).expect("create the folder of the reply");
        fs::write(folder.join("call"), call).expect("write the call");
        fs::write(folder.join("script"), script).expect("write the script");
    }

    /// The service behind Rex's default socket is in this state.
    pub fn rex_service(&self, state: &str) {
        self.rex_service_at(&self.path("runtime/rex/server.sock"), state);
    }

    /// The service behind this socket is in this state.
    pub fn rex_service_at(&self, socket: &str, state: &str) {
        let sockets = json!([
            {"listen": "/run/user/1000/bus", "unit": "dbus.socket", "activates": "dbus.service"},
            {"listen": "/run/user/1000/ask", "unit": "ask.socket", "activates": null},
            {"listen": socket, "unit": "my-rex.socket", "activates": "my-rex.service"},
        ]);
        self.reply(LIST_SOCKETS, &format!("echo '{sockets}'"));
        self.reply(
            "systemctl --user show my-rex.service --property=ActiveState --value",
            &format!("echo {state}"),
        );
    }

    /// Rex answers a lookup of these IDs, in this order: each is in this
    /// session, or gone. A session is in itself.
    pub fn rex_finds(&self, ids: &[(&str, Option<&str>)]) {
        let results: Vec<Value> = ids
            .iter()
            .map(|(id, session)| match session {
                Some(session) => {
                    let kind = id.split(':').next();
                    let target = json!({"kind": kind, "session_id": session, "label": "Some name"});
                    json!({"query": id, "status": "resolved", "target": target})
                }
                None => json!({"query": id, "status": "not_found"}),
            })
            .collect();
        let ids: Vec<&str> = ids.iter().map(|(id, _)| *id).collect();
        let reply = json!({ "results": results });
        self.reply(&lookup(&ids), &format!("echo '{reply}'"));
    }

    /// Rex answers what tabs it has: each has an ID, a session, and the folders of
    /// its panes. `only` is what moira asks about, or `{}` for all.
    pub fn rex_windows(&self, only: &Value, windows: &[(&str, &str, &[&str])]) {
        let tabs: Vec<Value> = windows
            .iter()
            .map(|(id, session, folders)| {
                let folders: Vec<String> = folders.iter().map(|folder| self.path(folder)).collect();
                json!({"window_id": id, "session_id": session, "folders": folders})
            })
            .collect();
        let reply = json!({ "tabs": tabs });
        self.reply(&read_windows(only), &format!("echo '{reply}'"));
    }

    /// Rex answers what is in these tabs: each of the open ones has an ID and its panes.
    pub fn rex_panes(&self, asked: &[&str], open: &[(&str, Value)]) {
        let tabs: Vec<Value> = open
            .iter()
            .map(|(id, panes)| json!({"window_id": id, "panes": panes}))
            .collect();
        let reply = json!({ "tabs": tabs });
        self.reply(&read_panes(asked), &format!("echo '{reply}'"));
    }

    /// Rex answers which apps are its clients, each with its ID and the state of its
    /// connection.
    pub fn rex_apps(&self, apps: &[(&str, &str)]) {
        let clients: Vec<Value> = apps
            .iter()
            .map(|(id, connection)| client(id, "app", connection))
            .collect();
        let reply = json!({ "clients": clients });
        self.reply(LIST_APPS, &format!("echo '{reply}'"));
    }

    /// Rex runs, and `rex events` plays back what is sent to the returned stream.
    pub fn rex_events(&self) -> EventStream {
        self.rex_service("active");
        let events = self.dir("fakes/events");
        let open = self.dir("fakes/events-open");
        let mut file = File::create(&events).expect("create the events");
        // Any call of `rex` is an event, also the one that waits for the first.
        self.reply(STATUS, "echo '{}'");
        file.write_all(b"{\"type\":\"client_joined\",\"payload\":{}}\n")
            .expect("send the first event");
        self.rex_windows(&json!({}), &[]);
        self.rex_apps(&[]);
        File::create(&open).expect("open the event stream");
        // It looks whether the stream is open before it reads, so that it never
        // misses the last events. Without the sandbox it ends too.
        let script = format!(
            "\
exec 3<'{}'
while :; do
  open=; [ -e '{}' ] && open=1
  cat <&3
  [ \"$open\" ] || exit 0
  sleep 0.02
done",
            events.display(),
            open.display()
        );
        self.reply(EVENTS, &script);
        EventStream { file, open }
    }

    /// The calls of `rex`, `systemctl` and `xdg-open` so far.
    pub fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.dir("fakes/calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    /// The calls of `rex` so far.
    pub fn rex_calls(&self) -> Vec<String> {
        let mut calls = self.calls();
        calls.retain(|call| call.starts_with("rex "));
        calls
    }

    /// What `state.json` holds about the Project at this folder.
    pub fn state_of(&self, folder: &str) -> Value {
        let state = fs::read(self.dir("state/moira/state.json")).expect("read the state");
        let state: Value = serde_json::from_slice(&state).expect("the state is JSON");
        state["projects"][self.path(folder)].clone()
    }

    pub fn root(&self) -> &Path {
        self.root.path()
    }

    pub fn dir(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }

    /// Writes moira's own `config.toml`, without automatic refreshes.
    pub fn config(&self, content: &str) {
        fs::create_dir_all(self.dir("config/moira")).expect("create the config folder");
        let config = format!("{content}{NO_AUTOMATIC_REFRESH}");
        fs::write(self.dir("config/moira/config.toml"), config).expect("write the config");
    }

    /// The content `config` wrote.
    pub fn read_config(&self) -> String {
        let config = fs::read_to_string(self.dir("config/moira/config.toml"));
        let config = config.expect("read the config");
        config.replace(NO_AUTOMATIC_REFRESH, "")
    }

    /// From now on, there are automatic refreshes with this interval.
    pub fn refresh_every(&self, interval: &str) {
        let config = self.read_config();
        let config = format!("{config}\n[refresh]\ninterval = {interval:?}\n");
        fs::write(self.dir("config/moira/config.toml"), config).expect("write the config");
    }

    /// The files of the cache for network sources with this ending.
    pub fn source_files(&self, ending: &str) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.dir("cache/moira/v1/sources")) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_str().unwrap().ends_with(ending))
            .collect()
    }

    /// Makes everything the cache knows about its sources this much older, as if
    /// moira had waited. When a token was rejected stays, because a daemon that runs
    /// compares it with its own start.
    pub fn time_passes(&self, time: Duration) {
        let time = u64::try_from(time.as_millis()).unwrap();
        for file in self.source_files(".json") {
            let mut cache: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            make_older(&mut cache, time);
            fs::write(file, cache.to_string()).expect("write the cache");
        }
    }

    /// Binds the Project at this folder to the Linear teams `ENG` and `OPS`.
    pub fn bind_to_linear(&self, folder: &str) {
        let path = self.path(folder);
        self.config(&format!(
            "\
[tracker.work]
kind = \"linear\"
[project.{path:?}]
account = \"work\"
scope = [\"ENG\", \"OPS\"]
"
        ));
    }

    /// Binds the Project at this folder to `MOIRA` of the Orbit at this URL.
    pub fn bind_to_orbit(&self, folder: &str, url: &str) {
        self.bind(folder, "orbit", url, &["MOIRA"]);
    }

    /// Binds the Project at this folder to `ENG` and `OPS` of the Linear at
    /// this URL.
    pub fn bind_to_linear_at(&self, folder: &str, url: &str) {
        self.bind(folder, "linear", url, &["ENG", "OPS"]);
    }

    /// Binds the Project at this folder to `acme/shop` of the GitHub at this URL.
    pub fn bind_to_github_at(&self, folder: &str, url: &str) {
        self.bind(folder, "github", url, &["acme/shop"]);
    }

    fn bind(&self, folder: &str, kind: &str, url: &str, scope: &[&str]) {
        let path = self.path(folder);
        let token = self.path("home/token");
        fs::write(&token, format!("{kind}_test\n")).expect("write the token");
        self.config(&format!(
            "\
[[state_category]]
name = \"Review\"
kind = \"started\"
[state_map]
\"In Progress\" = \"Review\"
[tracker.lab]
kind = {kind:?}
base_url = {url:?}
token_file = {token:?}
[project.{path:?}]
account = \"lab\"
scope = {scope:?}
"
        ));
    }

    /// Adds a line to the account of `bind`, and one to its Project.
    pub fn configure_start(&self, account: &str, project: &str) {
        let config = self.read_config();
        let table = "[tracker.lab]\n";
        let config = config.replace(table, &format!("{table}{account}\n"));
        self.config(&format!("{config}{project}\n"));
    }

    /// A program that gets only the sandbox's own environment.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.dir("home"))
            .env_clear()
            .env("PATH", &self.path)
            .env("HOME", self.dir("home"))
            .env("XDG_CONFIG_HOME", self.dir("config"))
            .env("XDG_DATA_HOME", self.dir("data"))
            .env("XDG_STATE_HOME", self.dir("state"))
            .env("XDG_CACHE_HOME", self.dir("cache"))
            .env("XDG_RUNTIME_DIR", self.dir("runtime"));
        if let Some(version) = &self.stub_wt_version {
            command.env("STUB_WT_VERSION", version);
        }
        if let Some(script) = &self.stub_wt_list {
            command.env("STUB_WT_LIST", script);
        }
        command
    }

    /// Runs moira in the home folder, which is outside any repo.
    pub fn moira(&self, args: &[&str]) -> Run {
        self.moira_in("home", args)
    }

    /// Runs moira in this folder of the sandbox.
    pub fn moira_in(&self, folder: &str, args: &[&str]) -> Run {
        let output = self
            .command(env!("CARGO_BIN_EXE_moira"))
            .current_dir(self.dir(folder))
            .args(args)
            .output()
            .expect("run moira");
        Run::from(output)
    }

    /// Runs a program that has to succeed in this folder of the sandbox.
    pub fn run_in(&self, folder: &str, program: &str, args: &[&str]) {
        let output = self
            .command(program)
            .current_dir(self.dir(folder))
            .args(args)
            .output()
            .expect("run the program");
        assert!(
            output.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Makes a repo with one commit on `main` in this folder of the sandbox.
    pub fn repo(&self, folder: &str) {
        std::fs::create_dir_all(self.dir(folder)).expect("create the repo's folder");
        self.run_in(folder, "git", &["init", "--quiet", "--initial-branch=main"]);
        self.run_in(folder, "git", &["config", "user.name", "Test"]);
        self.run_in(folder, "git", &["config", "user.email", "test@example.com"]);
        self.commit(folder, "First");
    }

    /// Makes an empty commit with this subject.
    pub fn commit(&self, folder: &str, subject: &str) {
        let message = format!("--message={subject}");
        self.run_in(
            folder,
            "git",
            &["commit", "--quiet", "--allow-empty", &message],
        );
    }

    /// The subject of the last commit in this folder.
    pub fn last_commit(&self, folder: &str) -> String {
        let output = self
            .command("git")
            .current_dir(self.dir(folder))
            .args(["log", "-1", "--format=%s"])
            .output()
            .expect("run git");
        Run::from(output).stdout.trim().to_owned()
    }

    /// Makes a Worktree with a new branch the way a user does, with `wt`.
    pub fn worktree(&self, repo: &str, branch: &str) {
        self.run_in(repo, "wt", &["switch", "--create", branch, "--no-cd"]);
    }

    /// zoxide knows this folder, as after a `cd` to it.
    pub fn visit(&self, folder: &str) {
        self.run_in("home", "zoxide", &["add", &self.path(folder)]);
    }

    /// Writes a repo's own worktrunk hooks, which nobody approved.
    pub fn project_hooks(&self, repo: &str, toml: &str) {
        let folder = self.dir(repo).join(".config");
        std::fs::create_dir_all(&folder).expect("create the repo's config folder");
        std::fs::write(folder.join("wt.toml"), toml).expect("write the hooks");
    }

    /// The absolute path of a file or folder of the sandbox, as text.
    pub fn path(&self, name: &str) -> String {
        self.dir(name)
            .into_os_string()
            .into_string()
            .expect("the sandbox's path is UTF-8")
    }
}

fn make_older(value: &mut Value, time: u64) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    for (name, value) in fields {
        match value.as_u64() {
            Some(at) if ["at", "tried", "since", "until"].contains(&name.as_str()) => {
                *value = json!(at - time);
            }
            _ => make_older(value, time),
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // A second panic would abort the whole suite.
        if !std::thread::panicking()
            && let Ok(calls) = fs::read_to_string(self.dir("fakes/unexpected"))
        {
            panic!("calls the test didn't prepare:\n{calls}");
        }
    }
}

/// A sandbox with the repo `home/moira`, a Project bound to this Orbit.
pub fn sandbox(orbit: &Orbit) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.bind_to_orbit("home/moira", &orbit.server.url);
    sandbox.moira_in("home/moira", &["list"]);
    sandbox
}

pub fn refresh(sandbox: &Sandbox) -> Run {
    sandbox.moira(&["refresh", "--json"])
}

/// What a refresh of the account of `bind` says when nothing went wrong but
/// these warnings.
pub fn assert_refreshed(run: &Run, kind: &str, warnings: &[&str]) {
    let source = json!({
        "role": "tracker",
        "name": "lab",
        "kind": kind,
        "error": null,
        "warnings": warnings,
    });
    assert_eq!(run.json(), json!({"sources": [source]}));
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

/// The kind and message of what a refresh says went wrong with its only source.
pub fn failure(run: &Run) -> (String, String) {
    let sources = run.json()["sources"].clone();
    assert_eq!(sources.as_array().unwrap().len(), 1, "{run:?}");
    assert_eq!(run.code, Some(1), "{run:?}");
    let error = |field: &str| sources[0]["error"][field].as_str().unwrap().to_owned();
    (error("kind"), error("message"))
}

/// The first Project as `moira list` has it, without the facts about its Issues.
pub fn listed(sandbox: &Sandbox) -> Value {
    without_facts(sandbox.moira(&["list", "--json"]).json()["projects"][0].clone())
}

/// The kind and the message of the error a command failed with.
pub fn error(run: &Run) -> (String, String) {
    let error = &run.json()["error"];
    let text = |name: &str| error[name].as_str().unwrap_or_default().to_owned();
    (text("kind"), text("message"))
}

/// Adds another Project, `home/other`, with the scope of `home/moira` in Orbit.
pub fn share_the_scope(sandbox: &Sandbox) {
    sandbox.repo("home/other");
    let path = sandbox.path("home/other");
    let config = sandbox.read_config();
    let table = format!("[project.{path:?}]\naccount = \"lab\"\nscope = [\"MOIRA\"]\n");
    sandbox.config(&format!("{config}{table}"));
}

/// This part of `moira list` without what `facts.rs` tests: what else the Trackers say
/// about an Issue.
pub fn without_facts(mut listed: Value) -> Value {
    const FACTS: [&str; 5] = [
        "is_in_current_cycle",
        "is_waiting",
        "priority",
        "labels",
        "assignees",
    ];
    match &mut listed {
        Value::Object(fields) => {
            fields.retain(|name, _| !FACTS.contains(&name.as_str()));
            for value in fields.values_mut() {
                *value = without_facts(value.take());
            }
        }
        Value::Array(items) => {
            for value in items {
                *value = without_facts(value.take());
            }
        }
        _ => {}
    }
    listed
}

/// What moira says about the two parts of a Start that didn't fail.
pub fn writes(moving: &str, assigning: &str) -> Value {
    json!([
        {"intent": "start", "part": "move", "outcome": moving, "error_kind": null},
        {"intent": "start", "part": "assign", "outcome": assigning, "error_kind": null},
    ])
}

/// Waits for something another process does.
pub fn wait_until(what: &str, mut is_true: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_true() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waited too long until {what}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// What the fake `rex events` plays back. It stays open until this is dropped.
pub struct EventStream {
    file: File,
    open: PathBuf,
}

impl EventStream {
    /// Sends these bytes, which are one line for each event.
    pub fn send(&mut self, lines: &[u8]) {
        self.file.write_all(lines).expect("send the events");
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        // The sandbox can be gone already.
        let _ = fs::remove_file(&self.open);
    }
}

/// How the daemon listens to Rex.
pub const EVENTS: &str = "rex --autostart=false events --all --json";

/// How moira checks that Rex answers.
pub const STATUS: &str = "rex --autostart=false api call server.status";

/// How the daemon asks which apps are connected.
pub const LIST_APPS: &str = r#"rex --autostart=false api call client.list {"kinds":["app"]}"#;

/// A client of this kind as Rex describes it.
pub fn client(id: &str, kind: &str, connection: &str) -> Value {
    json!({
        "client_id": id,
        "info": {"kind": kind, "platform": "linux", "name": "Rex", "version": "1.0.1"},
        "principal": {"kind": "peer", "transport": "unix", "display": "uid 1000"},
        "connected_at": "2026-12-22T16:48:28.651566378+01:00",
        "connection_state": connection,
    })
}

/// How the daemon reads the tabs of Rex, or only these.
pub fn read_windows(only: &Value) -> String {
    let script = include_str!("../../src/rex/tabs.lua").replace('\n', " ");
    let call = format!("rex --autostart=false do --json --args {only} --eval {script}");
    // As the fake logs it.
    call.trim_end().to_owned()
}

/// How moira reads what runs in these tabs.
pub fn read_panes(windows: &[&str]) -> String {
    let script = include_str!("../../src/rex/panes.lua");
    do_with_windows(windows, script)
}

/// How moira closes these tabs.
pub fn close_windows(windows: &[&str]) -> String {
    let script = include_str!("../../src/rex/close.lua");
    do_with_windows(windows, script)
}

fn do_with_windows(windows: &[&str], script: &str) -> String {
    let args = json!({ "windows": windows });
    let script = script.replace('\n', " ");
    let call = format!("rex --autostart=false do --json --args {args} --eval {script}");
    call.trim_end().to_owned()
}

/// How moira asks for the systemd sockets.
pub const LIST_SOCKETS: &str = "systemctl --user list-sockets --all --output=json";

/// How moira asks Rex for these IDs.
pub fn lookup(ids: &[&str]) -> String {
    let query = json!({"kinds": ["session", "window"], "queries": ids});
    format!("rex --autostart=false api call target.resolve {query}")
}

/// What a finished `moira` left behind.
#[derive(Debug)]
pub struct Run {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|error| panic!("stdout isn't JSON ({error}): {self:?}"))
    }
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        }
    }
}

#[test]
fn programs_see_only_the_sandbox() {
    let sandbox = Sandbox::new();
    let output = sandbox.command("env").output().expect("run env");
    let variables = String::from_utf8(output.stdout).unwrap();

    let mut names = Vec::new();
    for variable in variables.lines() {
        let (name, value) = variable.split_once('=').unwrap();
        names.push(name);
        if name != "PATH" {
            let folder = Path::new(value);
            assert!(folder.starts_with(sandbox.root()), "{variable}");
            assert!(folder.is_dir(), "{variable}");
        }
    }
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "HOME",
            "PATH",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
            "XDG_STATE_HOME",
        ]
    );
}

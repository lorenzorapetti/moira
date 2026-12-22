use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

/// A temporary home for one test. Programs run in it see none of the
/// developer's own files, tokens or `REX_*` variables.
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
        Self {
            root,
            path,
            stub_wt_version: None,
            stub_wt_list: None,
        }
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

    /// A sandbox with nothing on PATH.
    pub fn without_wt() -> Self {
        Self::with_path(String::new())
    }

    pub fn root(&self) -> &Path {
        self.root.path()
    }

    pub fn dir(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }

    /// Writes moira's own `config.toml`.
    pub fn config(&self, content: &str) {
        std::fs::create_dir_all(self.dir("config/moira")).expect("create the config folder");
        std::fs::write(self.dir("config/moira/config.toml"), content).expect("write the config");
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

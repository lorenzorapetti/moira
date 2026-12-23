//! The worktrunk client.

use std::fmt::{self, Display, Formatter};
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use semver::Version;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::error::{Error, Kind};
use crate::process::{self, output_within};

/// The oldest wt moira supports.
const OLDEST: Version = Version::new(0, 84, 0);
/// The newest wt that passed the suite: the one in `devenv.nix`.
const NEWEST_TESTED: Version = Version::new(0, 85, 1);

/// The only version of the `wt list` JSON moira can read.
const LIST_SCHEMA: u64 = 2;
/// How long a call that only reads may take. After it, `moira list` uses the cache.
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// What `wt list` says about one Project.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Listing {
    /// The branch of the main worktree.
    pub branch: Option<String>,
    pub worktrees: Vec<Worktree>,
    pub unmanaged: Vec<Unmanaged>,
    /// The branches of worktrees that are detached only until a rebase ends.
    #[serde(skip)]
    rebasing: Vec<String>,
}

impl Listing {
    /// The branches with a Worktree, also one that a rebase detached.
    pub fn branches(&self) -> impl Iterator<Item = &str> {
        let listed = self.worktrees.iter().map(|worktree| &worktree.branch);
        listed.chain(&self.rebasing).map(String::as_str)
    }

    pub fn has_worktree(&self, branch: &str) -> bool {
        self.branches().any(|listed| listed == branch)
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Worktree {
    pub branch: String,
    pub path: String,
    /// Nothing is known in a listing cached by an older moira.
    #[serde(default)]
    pub git: GitState,
}

/// How far the work in a Worktree is.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct GitState {
    /// What isn't committed. None if wt couldn't tell.
    pub changes: Option<Changes>,
    /// None if there is nothing to compare with, or wt couldn't tell.
    pub divergence: Option<Divergence>,
    /// It has conflicts now, or merging it into the default branch would.
    pub has_conflicts: bool,
    /// It has commits whose changes aren't in the default branch, not even squashed.
    /// False if wt couldn't tell, and in a listing cached by an older moira.
    #[serde(default)]
    pub has_unmerged_commits: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Changes {
    pub is_any: bool,
    /// In lines, which are none if only a file's name or mode changed.
    pub added: u64,
    pub deleted: u64,
}

/// In commits, seen from the default branch.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Divergence {
    pub ahead: u64,
    pub behind: u64,
}

/// A detached worktree, which moira doesn't manage.
#[derive(Debug, Deserialize, Serialize)]
pub struct Unmanaged {
    pub path: String,
}

/// One item of the `wt list` JSON.
#[derive(Deserialize)]
struct Item {
    branch: Option<String>,
    /// Only a branch that isn't here but on a remote has it.
    remote: Option<IgnoredAny>,
    /// Missing for a branch without one, which wt lists if its config says so.
    worktree: Option<ItemWorktree>,
    default_branch: Option<ItemDefaultBranch>,
}

#[derive(Deserialize)]
struct ItemWorktree {
    path: String,
    detached: bool,
    changes: Option<ItemChanges>,
}

/// In all of these, null is what wt couldn't tell, such as when it took too long.
#[derive(Deserialize)]
struct ItemChanges {
    staged: Option<bool>,
    modified: Option<bool>,
    untracked: Option<bool>,
    renamed: Option<bool>,
    deleted: Option<bool>,
    conflicted: Option<bool>,
    diff: Option<ItemDiff>,
}

#[derive(Deserialize)]
struct ItemDiff {
    added: u64,
    deleted: u64,
}

/// How a branch compares with the default branch.
#[derive(Deserialize)]
struct ItemDefaultBranch {
    ahead: Option<u64>,
    behind: Option<u64>,
    merge_conflicts: Option<bool>,
    /// Its changes are in the default branch, or wt couldn't tell. If they aren't there,
    /// wt leaves out the whole field.
    #[serde(rename = "integration", default, deserialize_with = "is_present")]
    can_be_integrated: bool,
}

/// True for whatever a field has, also null. Its default is for when it is missing.
fn is_present<'de, D: Deserializer<'de>>(field: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(field).map(|_| true)
}

impl ItemChanges {
    fn sum_up(&self) -> Option<Changes> {
        let flags = [
            self.staged,
            self.modified,
            self.untracked,
            self.renamed,
            self.deleted,
            self.conflicted,
        ];
        let is_any = flags.contains(&Some(true));
        if !is_any && flags.contains(&None) {
            return None;
        }
        let diff = self.diff.as_ref();
        Some(Changes {
            is_any,
            added: diff.map_or(0, |diff| diff.added),
            deleted: diff.map_or(0, |diff| diff.deleted),
        })
    }
}

impl GitState {
    fn of(changes: Option<&ItemChanges>, default_branch: Option<&ItemDefaultBranch>) -> Self {
        let has_conflicts = [
            changes.and_then(|changes| changes.conflicted),
            default_branch.and_then(|compared| compared.merge_conflicts),
        ]
        .contains(&Some(true));
        let has_unmerged_commits = default_branch.is_some_and(|compared| {
            compared.ahead.is_some_and(|ahead| ahead > 0) && !compared.can_be_integrated
        });
        Self {
            changes: changes.and_then(ItemChanges::sum_up),
            divergence: default_branch.and_then(|compared| {
                Some(Divergence {
                    ahead: compared.ahead?,
                    behind: compared.behind?,
                })
            }),
            has_conflicts,
            has_unmerged_commits,
        }
    }
}

/// A project hook that nobody approved.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Hook {
    /// When it runs, such as `pre-start`.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: Option<String>,
    /// As it is in the project's config, with its `{{ variables }}`.
    #[serde(rename(deserialize = "template"))]
    pub command: String,
    #[serde(default, skip_serializing)]
    needs_approval: bool,
}

impl Display for Hook {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.write_str(&self.kind)?;
        if let Some(name) = &self.name {
            write!(f, " {name}")?;
        }
        write!(f, ": {}", self.command)
    }
}

/// What to do with the hooks of a switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hooks {
    /// Run them, but fail if a project hook isn't approved.
    Approved,
    /// Run them all, approved or not.
    All,
    Skip,
}

/// What to ask `wt switch` for.
pub struct Switch<'a> {
    pub branch: &'a str,
    /// The branch doesn't exist yet.
    pub create: bool,
    /// Where a new branch starts, if not at the default branch.
    pub base: Option<&'a str>,
    pub hooks: Hooks,
}

/// The worktree `wt switch` made or found.
pub struct Switched {
    pub path: String,
    pub created: bool,
    /// What went wrong after that, such as a failing hook.
    pub failure: Option<Error>,
}

/// The `wt switch` JSON. It has no version, so moira asks for as little of it
/// as it can.
#[derive(Deserialize)]
struct SwitchResult {
    path: String,
    #[serde(default)]
    action: String,
}

/// The `wt` found on PATH.
pub struct Wt {
    pub version: Version,
}

impl Wt {
    /// Finds `wt` and warns if its version is unsupported. Call it once per
    /// run, so that the warning shows once.
    pub fn find() -> Result<Self, Error> {
        let mut command = Command::new("wt");
        command.arg("--version");
        let output = output_within(READ_TIMEOUT, command)
            .map_err(|error| {
                let reason = match error.kind() {
                    io::ErrorKind::NotFound => "is worktrunk installed and on PATH?".to_owned(),
                    _ => error.to_string(),
                };
                Error::new(Kind::WtFailed, format!("can't run `wt`: {reason}"))
            })?
            .ok_or_else(|| {
                let seconds = READ_TIMEOUT.as_secs();
                Error::new(
                    Kind::WtFailed,
                    format!("`wt --version` failed: it took over {seconds} s"),
                )
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(Error::new(
                Kind::WtFailed,
                format!("`wt --version` failed: {}", stderr.trim()),
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let version = parse_version(&stdout).ok_or_else(|| {
            Error::new(
                Kind::WtFailed,
                format!(
                    "can't read a version in the output of `wt --version`: {}",
                    stdout.trim()
                ),
            )
        })?;
        let wt = Self { version };
        if let Some(warning) = wt.warning() {
            eprintln!("warning: {warning}");
        }
        Ok(wt)
    }

    /// What to say about its version if that is unsupported.
    pub fn warning(&self) -> Option<String> {
        let version = &self.version;
        (!self.is_supported()).then(|| {
            format!("wt {version} is outside the supported range, {OLDEST} to {NEWEST_TESTED}")
        })
    }

    /// Lists the Project at this path.
    pub fn list(&self, project: &str) -> Result<Listing, Error> {
        let mut command = process::in_repo("wt", project.as_ref());
        command.args(["list", "--format=json"]);
        let json = read("list", command)?;
        parse_list(project, &json).map_err(|reason| failed("list", &reason))
    }

    /// The local branches of the Project at this path, with a worktree or not.
    pub fn branches(&self, project: &str) -> Result<Vec<String>, Error> {
        let mut command = process::in_repo("wt", project.as_ref());
        command.args(["list", "--branches", "--format=json"]);
        let json = read("list", command)?;
        let items = parse_items(&json).map_err(|reason| failed("list", &reason))?;
        // The user's own config can add the branches of remotes.
        let local = items.into_iter().filter(|item| item.remote.is_none());
        Ok(local.filter_map(|item| item.branch).collect())
    }

    /// Makes or finds the worktree of a branch. It has no time limit, because
    /// it waits for the user's hooks.
    pub fn switch(&self, folder: &Path, switch: &Switch) -> Result<Switched, Error> {
        let mut command = process::in_repo("wt", folder);
        command.args(["switch", "--format=json", "--no-cd"]);
        if switch.create {
            command.arg("--create");
        }
        if let Some(base) = switch.base {
            command.arg(format!("--base={base}"));
        }
        match switch.hooks {
            Hooks::Approved => {}
            Hooks::All => {
                command.arg("--yes");
            }
            Hooks::Skip => {
                command.arg("--no-hooks");
            }
        }
        let output = command
            .arg(switch.branch)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| failed("switch", &error.to_string()))?;
        let failure = (!output.status.success())
            .then(|| failed("switch", String::from_utf8_lossy(&output.stderr).trim()));
        // Also after a failure: the worktree can exist by then.
        match serde_json::from_slice::<SwitchResult>(&output.stdout) {
            Ok(result) => Ok(Switched {
                path: result.path,
                created: result.action == "created",
                failure,
            }),
            Err(error) => Err(failure
                .unwrap_or_else(|| failed("switch", &format!("can't read its JSON: {error}")))),
        }
    }

    /// The project hooks nobody approved that a switch would run: those of a
    /// new worktree too, or only those of an existing one.
    pub fn unapproved_hooks(&self, folder: &Path, new: bool) -> Result<Vec<Hook>, Error> {
        let runs: &[&str] = if new {
            &["pre-switch", "pre-start", "post-start", "post-switch"]
        } else {
            &["pre-switch", "post-switch"]
        };
        let mut command = process::in_repo("wt", folder);
        command.args(["hook", "show", "--format=json"]);
        let json = read("hook show", command)?;
        let mut hooks: Vec<Hook> = serde_json::from_slice(&json)
            .map_err(|error| failed("hook show", &format!("can't read its JSON: {error}")))?;
        hooks.retain(|hook| hook.needs_approval && runs.contains(&hook.kind.as_str()));
        Ok(hooks)
    }

    pub fn is_supported(&self) -> bool {
        (OLDEST..=NEWEST_TESTED).contains(&self.version)
    }
}

/// Runs a `wt` command that only reads, and returns its stdout.
fn read(name: &str, command: Command) -> Result<Vec<u8>, Error> {
    let output = output_within(READ_TIMEOUT, command)
        .map_err(|error| failed(name, &error.to_string()))?
        .ok_or_else(|| failed(name, &format!("it took over {} s", READ_TIMEOUT.as_secs())))?;
    if !output.status.success() {
        return Err(failed(name, String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(output.stdout)
}

fn failed(name: &str, reason: &str) -> Error {
    Error::new(Kind::WtFailed, format!("`wt {name}` failed: {reason}"))
}

fn parse_items(json: &[u8]) -> Result<Vec<Item>, String> {
    let unreadable = |error| format!("can't read its JSON: {error}");
    let mut json: Value = serde_json::from_slice(json).map_err(unreadable)?;
    if json.get("schema").and_then(Value::as_u64) != Some(LIST_SCHEMA) {
        return Err(format!("its JSON doesn't have schema {LIST_SCHEMA}"));
    }
    serde_json::from_value(json["items"].take()).map_err(unreadable)
}

fn parse_list(project: &str, json: &[u8]) -> Result<Listing, String> {
    let mut listing = Listing::default();
    for Item {
        branch,
        worktree,
        default_branch,
        ..
    } in parse_items(json)?
    {
        let Some(worktree) = worktree else {
            continue;
        };
        let path = worktree.path;
        let (branch, held) = if worktree.detached {
            (None, branch)
        } else {
            (branch, None)
        };
        // Not `main` from the JSON: in a bare repo that is a linked worktree.
        if path == project {
            listing.branch = branch;
        } else if let Some(branch) = branch {
            let git = GitState::of(worktree.changes.as_ref(), default_branch.as_ref());
            listing.worktrees.push(Worktree { branch, path, git });
        } else {
            listing.rebasing.extend(held);
            listing.unmanaged.push(Unmanaged { path });
        }
    }
    Ok(listing)
}

/// Reads `wt 0.84.0` or, from release builds, `wt v0.85.1`.
fn parse_version(output: &str) -> Option<Version> {
    let version = output.trim().strip_prefix("wt ")?;
    Version::parse(version.strip_prefix('v').unwrap_or(version)).ok()
}

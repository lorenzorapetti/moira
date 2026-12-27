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
/// The same for a call that has no cache to fall back on. `wt` compares every branch
/// anew after a fetch.
const PATIENT_TIMEOUT: Duration = Duration::from_secs(60);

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

/// Whether one of these worktrees of a Project is the Worktree of this branch. The one at
/// the Project's own path is none.
pub fn has_worktree(project: &str, worktrees: &[ListedWorktree], branch: &str) -> bool {
    let mut worktrees = worktrees.iter();
    // Not `is_main`: in a bare repo that is a linked worktree.
    worktrees.any(|worktree| worktree.path != project && worktree.branch.as_deref() == Some(branch))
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

/// Any worktree of a Project, with all that cleanup has to know of it.
#[derive(Debug)]
pub struct ListedWorktree {
    /// None if it is detached, unless that is only until a rebase ends.
    pub branch: Option<String>,
    pub path: String,
    /// The ID of its last commit.
    pub head: Option<String>,
    /// The main worktree, or in a bare repo the one of the default branch.
    pub is_main: bool,
    pub is_detached: bool,
    pub is_locked: bool,
    /// Another worktree has the same branch.
    pub is_duplicate: bool,
    /// Its folder is gone, so `wt` knows nothing of what follows.
    pub is_gone: bool,
    /// Whether anything isn't committed. None if wt couldn't tell.
    pub has_changes: Option<bool>,
    pub operation: Operation,
    /// How many of its commits aren't in the default branch, squashed ones included.
    /// None if wt couldn't tell, or the two have no common commit.
    pub ahead: Option<u64>,
    pub integration: Integration,
}

/// What git is in the middle of, such as a merge.
#[derive(Debug, PartialEq, Eq)]
pub enum Operation {
    None,
    Is(String),
    Unknown,
}

/// Whether the changes of a branch are in the default branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integration {
    None,
    By(IntegrationReason),
    /// `wt` couldn't tell, or gave a reason moira doesn't know.
    Unknown,
}

/// How `wt` knows that the changes are there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationReason {
    SameCommit,
    Ancestor,
    NoAddedChanges,
    TreesMatch,
    MergeAddsNothing,
    PatchIdMatch,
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
    head: Option<ItemHead>,
    /// Only a branch that isn't here but on a remote has it.
    remote: Option<IgnoredAny>,
    /// Missing for a branch without one, which wt lists if its config says so.
    worktree: Option<ItemWorktree>,
    default_branch: Option<ItemDefaultBranch>,
}

#[derive(Deserialize)]
struct ItemHead {
    sha: Option<String>,
}

#[derive(Deserialize)]
struct ItemWorktree {
    path: String,
    #[serde(default)]
    main: bool,
    detached: bool,
    /// It is there for a locked one only, and the next one for a gone folder.
    #[serde(default, rename = "locked", deserialize_with = "is_present")]
    is_locked: bool,
    prunable: Option<IgnoredAny>,
    #[serde(default)]
    duplicate_branch: bool,
    #[serde(default, deserialize_with = "present")]
    operation: Present<String>,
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
    /// If its changes aren't in the default branch, wt leaves out the whole field.
    #[serde(default, deserialize_with = "present")]
    integration: Present<ItemIntegration>,
}

#[derive(Deserialize)]
struct ItemIntegration {
    reason: Value,
}

/// A field that says something by being left out.
#[derive(Default)]
enum Present<T> {
    #[default]
    Missing,
    /// wt couldn't tell.
    Null,
    Is(T),
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    field: D,
) -> Result<Present<T>, D::Error> {
    let value = Option::deserialize(field)?;
    Ok(value.map_or(Present::Null, Present::Is))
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
        let has_unmerged_commits = default_branch
            .is_some_and(|compared| has_unmerged_commits(compared.ahead, compared.integration()));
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

impl ItemDefaultBranch {
    fn integration(&self) -> Integration {
        match &self.integration {
            Present::Missing => Integration::None,
            Present::Is(ItemIntegration { reason }) => {
                IntegrationReason::deserialize(reason).map_or(Integration::Unknown, Integration::By)
            }
            Present::Null => Integration::Unknown,
        }
    }
}

/// Whether there are commits whose changes aren't in the default branch, not even
/// squashed. False if wt couldn't tell.
fn has_unmerged_commits(ahead: Option<u64>, integration: Integration) -> bool {
    ahead.is_some_and(|ahead| ahead > 0) && integration == Integration::None
}

impl ListedWorktree {
    pub fn has_unmerged_commits(&self) -> bool {
        has_unmerged_commits(self.ahead, self.integration)
    }

    /// None if the item is no worktree. `project` is the path of the main one.
    fn of(project: &str, item: Item) -> Option<Self> {
        let worktree = item.worktree?;
        let compared = item.default_branch;
        let integration = compared
            .as_ref()
            .map_or(Integration::Unknown, ItemDefaultBranch::integration);
        Some(Self {
            branch: item.branch,
            head: item.head.and_then(|head| head.sha),
            is_main: worktree.main || worktree.path == project,
            is_detached: worktree.detached,
            is_locked: worktree.is_locked,
            is_duplicate: worktree.duplicate_branch,
            is_gone: worktree.prunable.is_some(),
            has_changes: worktree
                .changes
                .and_then(|changes| Some(changes.sum_up()?.is_any)),
            operation: match worktree.operation {
                Present::Missing => Operation::None,
                Present::Null => Operation::Unknown,
                Present::Is(name) => Operation::Is(name),
            },
            ahead: compared.and_then(|compared| compared.ahead),
            integration,
            path: worktree.path,
        })
    }
}

/// A project hook that nobody approved.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Hook {
    /// When it runs, such as `pre-start`.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: Option<String>,
    /// As it is in the project's config, with its `{{ variables }}`. `wt` calls it
    /// `template`.
    #[serde(alias = "template")]
    pub command: String,
}

/// A hook as `wt hook show` has it.
#[derive(Deserialize)]
struct ShownHook {
    #[serde(flatten)]
    hook: Hook,
    #[serde(default)]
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

/// The kinds of hooks `wt` wants approved before it makes a worktree and switches to it.
pub const HOOKS_OF_CREATE: &[&str] = &["pre-switch", "pre-start", "post-start", "post-switch"];
/// The same for an existing worktree.
pub const HOOKS_OF_SWITCH: &[&str] = &["pre-switch", "post-switch"];
/// The same for removing one. It asks about `post-switch` even if it won't switch.
pub const HOOKS_OF_REMOVE: &[&str] = &["pre-remove", "post-remove", "post-switch"];

/// What to do with the hooks of a switch or a removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hooks {
    /// Run them, but fail if a project hook isn't approved.
    Approved,
    /// Run them all, approved or not.
    All,
    Skip,
}

impl Hooks {
    fn flag(self) -> Option<&'static str> {
        match self {
            Self::Approved => None,
            Self::All => Some("--yes"),
            Self::Skip => Some("--no-hooks"),
        }
    }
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

/// What to ask `wt remove` for.
pub struct Remove<'a> {
    pub branch: &'a str,
    pub delete_branch: DeleteBranch,
    pub hooks: Hooks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteBranch {
    IfMerged,
    Always,
    Never,
}

/// The worktree `wt remove` removed.
pub struct Removed {
    pub branch: BranchFate,
    /// What went wrong after that.
    pub failure: Option<Error>,
}

/// What happened to the branch of a removed worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchFate {
    Deleted,
    /// It is still there, for this reason in the words of `wt`.
    Kept(String),
    /// Nobody can tell.
    Unknown,
}

/// One item of the `wt remove` JSON, which has no version either.
#[derive(Deserialize)]
struct RemoveResult {
    branch: Option<String>,
    branch_outcome: String,
}

/// The `wt` found on PATH.
#[derive(Clone)]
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

    /// All worktrees of the Project at this path, for cleanup.
    pub fn worktrees(&self, project: &str) -> Result<Vec<ListedWorktree>, Error> {
        let mut command = process::in_repo("wt", project.as_ref());
        command.args(["list", "--format=json"]);
        let json = read_within(PATIENT_TIMEOUT, "list", command)?;
        let items = parse_items(&json).map_err(|reason| failed("list", &reason))?;
        let items = items.into_iter();
        Ok(items
            .filter_map(|item| ListedWorktree::of(project, item))
            .collect())
    }

    /// The name of the default branch of the Project at this path. `wt` can ask the
    /// remote for it.
    pub fn default_branch(&self, project: &str) -> Result<String, Error> {
        const NAME: &str = "config state default-branch";
        let mut command = process::in_repo("wt", project.as_ref());
        command.args(NAME.split(' '));
        let stdout = read_within(PATIENT_TIMEOUT, NAME, command)?;
        let branch = String::from_utf8_lossy(&stdout).trim().to_owned();
        if branch.is_empty() {
            return Err(failed(NAME, "there is none"));
        }
        Ok(branch)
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
        command.args(switch.hooks.flag());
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

    /// Removes the Worktree of a branch of the Project at this path. It never forces
    /// that, and has no time limit, because it waits for the user's hooks.
    pub fn remove(&self, project: &str, remove: &Remove) -> Result<Removed, Error> {
        let mut command = process::in_repo("wt", project.as_ref());
        // In the background, nobody would tell what happened to the branch.
        command.args(["remove", "--foreground", "--format=json"]);
        match remove.delete_branch {
            DeleteBranch::IfMerged => {}
            DeleteBranch::Always => {
                command.arg("-D");
            }
            DeleteBranch::Never => {
                command.arg("--no-delete-branch");
            }
        }
        let output = command
            .args(remove.hooks.flag())
            .arg(remove.branch)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| failed("remove", &error.to_string()))?;
        let failure = (!output.status.success())
            .then(|| failed("remove", String::from_utf8_lossy(&output.stderr).trim()));
        // Also after a failure: the worktree can be gone by then.
        let results = serde_json::from_slice::<Vec<RemoveResult>>(&output.stdout);
        let reason = match results {
            Ok(results) => {
                let mut results = results.into_iter();
                let removed =
                    results.find(|result| result.branch.as_deref() == Some(remove.branch));
                if let Some(removed) = removed {
                    let branch = match removed.branch_outcome.as_str() {
                        "deleted" => BranchFate::Deleted,
                        _ => BranchFate::Kept(removed.branch_outcome),
                    };
                    return Ok(Removed { branch, failure });
                }
                "it removed nothing".to_owned()
            }
            Err(error) => format!("can't read its JSON: {error}"),
        };
        Err(failure.unwrap_or_else(|| failed("remove", &reason)))
    }

    /// The project hooks of these kinds that nobody approved.
    pub fn unapproved_hooks(&self, folder: &Path, kinds: &[&str]) -> Result<Vec<Hook>, Error> {
        let mut command = process::in_repo("wt", folder);
        command.args(["hook", "show", "--format=json"]);
        let json = read("hook show", command)?;
        let hooks: Vec<ShownHook> = serde_json::from_slice(&json)
            .map_err(|error| failed("hook show", &format!("can't read its JSON: {error}")))?;
        let hooks = hooks.into_iter().filter(|shown| shown.needs_approval);
        let hooks = hooks.map(|shown| shown.hook);
        Ok(hooks
            .filter(|hook| kinds.contains(&hook.kind.as_str()))
            .collect())
    }

    pub fn is_supported(&self) -> bool {
        (OLDEST..=NEWEST_TESTED).contains(&self.version)
    }
}

/// Runs a `wt` command that only reads, and returns its stdout.
fn read(name: &str, command: Command) -> Result<Vec<u8>, Error> {
    read_within(READ_TIMEOUT, name, command)
}

fn read_within(timeout: Duration, name: &str, command: Command) -> Result<Vec<u8>, Error> {
    let output = output_within(timeout, command)
        .map_err(|error| failed(name, &error.to_string()))?
        .ok_or_else(|| failed(name, &format!("it took over {} s", timeout.as_secs())))?;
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

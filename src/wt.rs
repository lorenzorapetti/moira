//! The worktrunk client.

use std::io;
use std::process::Command;
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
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
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Worktree {
    pub branch: String,
    pub path: String,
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
    /// Missing for a branch without one, which wt lists if its config says so.
    worktree: Option<ItemWorktree>,
}

#[derive(Deserialize)]
struct ItemWorktree {
    path: String,
    detached: bool,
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
        if !wt.is_supported() {
            eprintln!(
                "warning: wt {} is outside the supported range, {OLDEST} to {NEWEST_TESTED}",
                wt.version
            );
        }
        Ok(wt)
    }

    /// Lists the Project at this path.
    pub fn list(&self, project: &str) -> Result<Listing, Error> {
        let mut command = process::in_repo("wt", project.as_ref());
        command.args(["list", "--format=json"]);
        let output = output_within(READ_TIMEOUT, command)
            .map_err(|error| list_failed(&error.to_string()))?
            .ok_or_else(|| list_failed(&format!("it took over {} s", READ_TIMEOUT.as_secs())))?;
        if !output.status.success() {
            return Err(list_failed(String::from_utf8_lossy(&output.stderr).trim()));
        }
        parse_list(project, &output.stdout).map_err(|reason| list_failed(&reason))
    }

    pub fn is_supported(&self) -> bool {
        (OLDEST..=NEWEST_TESTED).contains(&self.version)
    }
}

fn list_failed(reason: &str) -> Error {
    Error::new(Kind::WtFailed, format!("`wt list` failed: {reason}"))
}

fn parse_list(project: &str, json: &[u8]) -> Result<Listing, String> {
    let unreadable = |error| format!("can't read its JSON: {error}");
    let mut json: Value = serde_json::from_slice(json).map_err(unreadable)?;
    if json.get("schema").and_then(Value::as_u64) != Some(LIST_SCHEMA) {
        return Err(format!("its JSON doesn't have schema {LIST_SCHEMA}"));
    }
    let items: Vec<Item> = serde_json::from_value(json["items"].take()).map_err(unreadable)?;

    let mut listing = Listing::default();
    for Item { branch, worktree } in items {
        let Some(worktree) = worktree else {
            continue;
        };
        let path = worktree.path;
        let branch = branch.filter(|_| !worktree.detached);
        // Not `main` from the JSON: in a bare repo that is a linked worktree.
        if path == project {
            listing.branch = branch;
        } else if let Some(branch) = branch {
            listing.worktrees.push(Worktree { branch, path });
        } else {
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

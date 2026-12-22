//! The worktrunk client.

use std::io;
use std::process::Command;

use semver::Version;

use crate::error::{Error, Kind};

/// The oldest wt moira supports.
const OLDEST: Version = Version::new(0, 84, 0);
/// The newest wt that passed the suite: the one in `devenv.nix`.
const NEWEST_TESTED: Version = Version::new(0, 85, 1);

/// The `wt` found on PATH.
pub struct Wt {
    pub version: Version,
}

impl Wt {
    /// Finds `wt` and warns if its version is unsupported. Call it once per
    /// run, so that the warning shows once.
    pub fn find() -> Result<Self, Error> {
        let output = Command::new("wt")
            .arg("--version")
            .output()
            .map_err(|error| {
                let reason = match error.kind() {
                    io::ErrorKind::NotFound => "is worktrunk installed and on PATH?".to_owned(),
                    _ => error.to_string(),
                };
                Error::new(Kind::WtFailed, format!("can't run `wt`: {reason}"))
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

    pub fn is_supported(&self) -> bool {
        (OLDEST..=NEWEST_TESTED).contains(&self.version)
    }
}

/// Reads `wt 0.84.0` or, from release builds, `wt v0.85.1`.
fn parse_version(output: &str) -> Option<Version> {
    let version = output.trim().strip_prefix("wt ")?;
    Version::parse(version.strip_prefix('v').unwrap_or(version)).ok()
}

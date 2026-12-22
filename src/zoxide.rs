//! The folders the user goes to, from zoxide, which is optional.

use std::process::Command;
use std::time::Duration;

use crate::process;

const TIMEOUT: Duration = Duration::from_secs(2);

/// The folders zoxide knows that are still there, the most used first. None
/// without zoxide, or if it fails.
pub fn folders() -> Vec<String> {
    let mut command = Command::new("zoxide");
    command.args(["query", "--list"]);
    let Ok(Some(output)) = process::output_within(TIMEOUT, command) else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let lines = output.stdout.split(|byte| *byte == b'\n');
    lines
        .filter(|line| !line.is_empty())
        .filter_map(|line| String::from_utf8(line.to_vec()).ok())
        .collect()
}

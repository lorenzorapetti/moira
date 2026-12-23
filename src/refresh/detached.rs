//! Starting a refresh that goes on without the process that starts it.

use std::env;
use std::io;
use std::process::Command;

use crate::process;

/// Starts an automatic refresh of the Project at this path, or of all of them.
pub fn start(project: Option<&str>) -> io::Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command.args(["refresh", "--if-old"]);
    command.args(project.map(|path| format!("--project={path}")));
    // Rex stops what is left of an action's session when the action is over, so the
    // refresh gets a session of its own before it runs.
    process::detach(&mut command).spawn()?;
    Ok(())
}

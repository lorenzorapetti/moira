//! Starting a refresh that goes on without the process that starts it.

use std::env;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

/// Starts an automatic refresh of the Project at this path, or of all of them.
pub fn start(project: Option<&str>) -> io::Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command.args(["refresh", "--if-old"]);
    command.args(project.map(|path| format!("--project={path}")));
    command
        // The folder moira runs in can be a Worktree that is removed meanwhile.
        .current_dir("/")
        // Whoever reads moira's output waits until nobody can write to it.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Rex stops what is left of an action's session when the action is over, so
    // the refresh gets a session of its own before it runs.
    // SAFETY: the closure only makes a system call, which is allowed after a fork.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
    command.spawn()?;
    Ok(())
}

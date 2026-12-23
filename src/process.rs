//! Running other programs.

use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// The variables git sets for its hooks and aliases. They would make git and
/// `wt` look at that repo and not at the folder they are asked about.
const GIT_VARIABLES: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

/// A program that works on the repo at `folder`. Both git and `wt` take `-C`.
pub fn in_repo(program: &str, folder: &Path) -> Command {
    let mut command = Command::new(program);
    command.arg("-C").arg(folder);
    for variable in GIT_VARIABLES {
        command.env_remove(variable);
    }
    command
}

/// Lets a program go on without moira, whatever ends that, and without its terminal.
pub fn detach(command: &mut Command) -> &mut Command {
    command
        // The folder moira runs in can be a Worktree that is removed meanwhile.
        .current_dir("/")
        // Whoever reads moira's output waits until nobody can write to it.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: the closure only makes a system call, which is allowed after a fork.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        })
    }
}

/// Runs a program to its end, or kills it and returns None at the timeout.
pub fn output_within(timeout: Duration, mut command: Command) -> io::Result<Option<Output>> {
    let deadline = Instant::now() + timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = read_in_background(child.stdout.take().expect("stdout is piped"));
    let stderr = read_in_background(child.stderr.take().expect("stderr is piped"));
    let left = || deadline.saturating_duration_since(Instant::now());
    let read = stdout
        .recv_timeout(left())
        .and_then(|stdout| Ok((stdout, stderr.recv_timeout(left())?)));
    let Ok((stdout, stderr)) = read else {
        child.kill()?;
        child.wait()?;
        return Ok(None);
    };
    let Some(status) = end_within(left(), &mut child)? else {
        return Ok(None);
    };
    Ok(Some(Output {
        status,
        stdout: stdout?,
        stderr: stderr?,
    }))
}

/// Waits for a program that closed its output, or kills it and returns None at the
/// timeout. It normally ends right after that, but it doesn't have to.
pub fn end_within(timeout: Duration, child: &mut Child) -> io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// The thread is never joined: a program left behind by a killed one can keep
/// the pipe open.
fn read_in_background(mut pipe: impl Read + Send + 'static) -> Receiver<io::Result<Vec<u8>>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = pipe.read_to_end(&mut bytes).map(|_| bytes);
        // Nobody listens any more after a timeout.
        let _ = sender.send(result);
    });
    receiver
}

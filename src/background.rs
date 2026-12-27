//! Running a program that the caller doesn't wait for and whose answer it reads from a
//! file later. Everything a Rex block runs itself freezes it until that ends, and dies with
//! the key that started it.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::clock;
use crate::process::{detach, output_within};
use crate::xdg;

/// How long a program can normally take. A question to the user in Rex's palette counts too.
const TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// After how long nobody comes for an answer any more.
const KEPT: Duration = Duration::from_secs(60 * 60);

/// How long a program can take before it is killed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TimeLimit {
    Normal,
    /// For one that must not be cut off midway, such as a removal that waits for hooks.
    None,
}

/// What came of the program.
#[derive(Serialize)]
struct Answer {
    /// None if it didn't run to its end.
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Starts the program. Returns the file that has its answer once it ended.
pub fn start(program: &[OsString], limit: TimeLimit) -> io::Result<PathBuf> {
    let folder = xdg::runtime_base()?.join("moira/answers");
    fs::create_dir_all(&folder)?;
    drop_old(&folder);
    let answer = folder.join(format!("{}-{}.json", clock::now(), process::id()));
    let mut command = Command::new(env::current_exe()?);
    command.args(["background", "--answer"]).arg(&answer);
    if limit == TimeLimit::None {
        command.arg("--no-timeout");
    }
    detach(command.arg("--").args(program)).spawn()?;
    Ok(answer)
}

/// Runs the program to its end, and puts its answer in this file in one go.
pub fn run(program: &[OsString], limit: TimeLimit, file: &Path) -> io::Result<()> {
    let answer = serde_json::to_string(&ask(program, limit))?;
    let unfinished = file.with_extension("tmp");
    fs::write(&unfinished, answer)?;
    fs::rename(unfinished, file)
}

fn ask(program: &[OsString], limit: TimeLimit) -> Answer {
    let failed = |reason: String| Answer {
        code: None,
        stdout: String::new(),
        stderr: reason,
    };
    let [name, args @ ..] = program else {
        unreachable!("clap requires one");
    };
    let mut command = Command::new(name);
    command.args(args);
    let name = name.display();
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    let output = match limit {
        TimeLimit::Normal => output_within(TIMEOUT, command),
        TimeLimit::None => command.stdin(Stdio::null()).output().map(Some),
    };
    match output {
        Ok(Some(output)) => Answer {
            code: output.status.code(),
            stdout: text(output.stdout),
            stderr: text(output.stderr),
        },
        Ok(None) => failed(format!("{name} took over {} min", TIMEOUT.as_secs() / 60)),
        Err(error) => failed(format!("can't run {name}: {error}")),
    }
}

/// Drops the answers for a dashboard that was closed meanwhile. What fails can wait.
fn drop_old(folder: &Path) {
    let Ok(files) = fs::read_dir(folder) else {
        return;
    };
    for file in files.flatten() {
        let changed = file.metadata().and_then(|file| file.modified());
        let age = changed.map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
        if age.is_ok_and(|age| age > KEPT) {
            let _ = fs::remove_file(file.path());
        }
    }
}

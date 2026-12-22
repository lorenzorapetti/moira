//! The Rex client. It never starts Rex.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{Error, Kind};
use crate::process::{end_within, output_within};
use crate::xdg;

/// For both calls of `systemctl` together.
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(2);
const REX_TIMEOUT: Duration = Duration::from_secs(5);
/// How `rex` exits when no server runs and it may not start one.
const NO_SERVER: i32 = 4;

/// Why Rex gave no answer.
#[derive(Clone, Debug)]
pub enum Unavailable {
    NotRunning,
    /// Rex may be running all the same, for this reason.
    CantTell(String),
}

impl Unavailable {
    pub fn reason(self) -> String {
        match self {
            Self::NotRunning => "Rex isn't running".to_owned(),
            Self::CantTell(reason) => reason,
        }
    }
}

impl From<Unavailable> for Error {
    fn from(unavailable: Unavailable) -> Self {
        let message = match unavailable {
            Unavailable::NotRunning => unavailable.reason(),
            Unavailable::CantTell(reason) => format!("can't reach Rex: {reason}"),
        };
        Self::new(Kind::RexUnavailable, message)
    }
}

/// The answer of `target.resolve`: one result per ID, in the same order.
#[derive(Deserialize)]
struct Lookup {
    results: Vec<LookupResult>,
}

#[derive(Deserialize)]
struct LookupResult {
    status: String,
    target: Option<Target>,
}

#[derive(Deserialize)]
struct Target {
    session_id: String,
}

/// Finds windows and sessions by their full IDs. For each, it returns the ID of
/// the session it is in (for a session, its own), or None if it is gone. Without
/// IDs, it only checks that Rex answers.
pub fn find(ids: &[&str]) -> Result<Vec<Option<String>>, Unavailable> {
    if ids.is_empty() {
        // A lookup of nothing is an error to Rex.
        call(&["api", "call", "server.status"])?;
        return Ok(Vec::new());
    }
    let query = json!({"kinds": ["session", "window"], "queries": ids}).to_string();
    let stdout = call(&["api", "call", "target.resolve", &query])?;
    let unreadable =
        |reason: &str| Unavailable::CantTell(format!("can't read its answer: {reason}"));
    let lookup: Lookup =
        serde_json::from_slice(&stdout).map_err(|error| unreadable(&error.to_string()))?;
    if lookup.results.len() != ids.len() {
        return Err(unreadable("it has the wrong number of results"));
    }
    let session = |result: LookupResult| match (result.status.as_str(), result.target) {
        ("resolved", None) => Err(unreadable("a result has no target")),
        ("resolved", Some(target)) => Ok(Some(target.session_id)),
        ("ambiguous", _) => Err(unreadable("an ID is ambiguous")),
        // Rex's docs say to treat a status they don't list as `not_found`.
        _ => Ok(None),
    };
    lookup.results.into_iter().map(session).collect()
}

/// Runs an action of the user's Rex config and returns its result as JSON. It
/// has no time limit, because the action can wait for an answer in the palette.
pub fn run_action(name: &str, args: &Value) -> Result<Vec<u8>, Unavailable> {
    run(&["do", name, "--json", "--args", &args.to_string()], None)
}

/// Hands over every event of every session, as long as Rex runs, and returns why
/// that is over. It goes on after a line it can't read. What `rex` says on stderr
/// goes to moira's own.
pub fn follow(on_event: impl FnMut(Value)) -> Unavailable {
    let mut command = match command(&["events", "--all", "--json"]) {
        Ok(command) => command,
        Err(unavailable) => return unavailable,
    };
    match stream(&mut command, on_event) {
        Err(error) => failed("rex", &error.to_string()),
        Ok(status) => status
            .and_then(|status| rex_failure(status, b""))
            .unwrap_or_else(|| Unavailable::CantTell("its event stream ended".to_owned())),
    }
}

/// Runs a program to the end of its stdout and hands over each line that is JSON.
/// Returns None if it had to be killed after that.
fn stream(
    command: &mut Command,
    mut on_event: impl FnMut(Value),
) -> io::Result<Option<ExitStatus>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let mut line = Vec::new();
    while stdout.read_until(b'\n', &mut line)? > 0 {
        if let Ok(event) = serde_json::from_slice(&line) {
            on_event(event);
        }
        line.clear();
    }
    end_within(REX_TIMEOUT, &mut child)
}

/// Runs a `rex` command that answers at once.
fn call(args: &[&str]) -> Result<Vec<u8>, Unavailable> {
    run(args, Some(REX_TIMEOUT))
}

/// Runs `rex` and returns its stdout.
fn run(args: &[&str], timeout: Option<Duration>) -> Result<Vec<u8>, Unavailable> {
    let mut command = command(args)?;
    let output = match timeout {
        Some(timeout) => output_within(timeout, command)
            .map_err(|error| failed("rex", &error.to_string()))?
            .ok_or_else(|| timed_out("rex", timeout))?,
        None => command
            .stdin(Stdio::null())
            .output()
            .map_err(|error| failed("rex", &error.to_string()))?,
    };
    match rex_failure(output.status, &output.stderr) {
        Some(unavailable) => Err(unavailable),
        None => Ok(output.stdout),
    }
}

/// A call of `rex` that is safe to make now. Every call goes through here.
///
/// With socket activation, any connection starts Rex, whatever `--autostart`
/// says. So this first asks systemd about the service behind the socket, every
/// time. If Rex stops between that and the call, the call starts it again.
fn command(args: &[&str]) -> Result<Command, Unavailable> {
    let runtime_dir =
        xdg::runtime_base().map_err(|error| Unavailable::CantTell(error.to_string()))?;
    let socket = socket(&runtime_dir)?;
    let systemctl = Systemctl {
        runtime_dir,
        deadline: Instant::now() + SYSTEMCTL_TIMEOUT,
    };
    if let Some(service) = systemctl.service_behind(&socket)? {
        let output = systemctl
            .run(&["show", &service, "--property=ActiveState", "--value"])
            .map_err(|error| failed("systemctl", &error.to_string()))?
            .ok_or_else(|| timed_out("systemctl", SYSTEMCTL_TIMEOUT))?;
        let stdout = succeeded("systemctl", output)?;
        match String::from_utf8_lossy(&stdout).trim() {
            "active" | "reloading" | "refreshing" | "activating" => {}
            "inactive" | "failed" => return Err(Unavailable::NotRunning),
            // While it stops, its programs can still be alive.
            state => return Err(Unavailable::CantTell(format!("{service} is {state}"))),
        }
    }
    let mut command = Command::new("rex");
    command.arg("--autostart=false").args(args);
    Ok(command)
}

/// The socket `rex` would connect to.
fn socket(runtime_dir: &Path) -> Result<PathBuf, Unavailable> {
    let server = env::var_os("REX_SERVER").unwrap_or_default();
    if server.is_empty() {
        return Ok(runtime_dir.join("rex/server.sock"));
    }
    let bytes = server.as_bytes();
    let path = Path::new(OsStr::from_bytes(
        bytes.strip_prefix(b"unix://").unwrap_or(bytes),
    ));
    // `rex` takes anything else for a host.
    if !path.is_absolute() {
        return Err(Unavailable::CantTell(format!(
            "REX_SERVER is {}, and moira only works with a local Rex",
            server.display()
        )));
    }
    Ok(path.to_owned())
}

/// A socket systemd listens on.
#[derive(Deserialize)]
struct Socket {
    listen: PathBuf,
    /// Its service.
    activates: Option<String>,
}

/// The user's systemd, asked for one check.
struct Systemctl {
    runtime_dir: PathBuf,
    deadline: Instant,
}

impl Systemctl {
    /// The service systemd starts when something connects to this socket. None
    /// if there is none, or no user systemd to ask.
    fn service_behind(&self, socket: &Path) -> Result<Option<String>, Unavailable> {
        let output = match self.run(&["list-sockets", "--all", "--output=json"]) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failed("systemctl", &error.to_string())),
            Ok(None) => return Err(timed_out("systemctl", SYSTEMCTL_TIMEOUT)),
            Ok(Some(output)) if found_no_systemd(&output) => return Ok(None),
            Ok(Some(output)) => succeeded("systemctl", output)?,
        };
        let sockets: Vec<Socket> = serde_json::from_slice(&output)
            .map_err(|error| failed("systemctl", &format!("can't read its JSON: {error}")))?;
        // Either path can go through a link.
        let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let socket = real(socket);
        Ok(sockets
            .into_iter()
            .find(|candidate| real(&candidate.listen) == socket)
            .and_then(|found| found.activates))
    }

    /// Runs `systemctl` to its end, or returns None at the deadline.
    fn run(&self, args: &[&str]) -> io::Result<Option<Output>> {
        let mut command = Command::new("systemctl");
        command
            .arg("--user")
            .args(args)
            .env("LC_ALL", "C")
            .env("XDG_RUNTIME_DIR", &self.runtime_dir);
        let left = self.deadline.saturating_duration_since(Instant::now());
        output_within(left, command)
    }
}

/// Whether `systemctl` failed because no user systemd runs. After any other
/// failure there may be one, and calling `rex` could start Rex.
fn found_no_systemd(output: &Output) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr);
    !output.status.success()
        && ["Failed to connect to", "not been booted with systemd"]
            .iter()
            .any(|message| stderr.contains(message))
}

fn succeeded(program: &str, output: Output) -> Result<Vec<u8>, Unavailable> {
    match failure(program, output.status, &output.stderr) {
        Some(unavailable) => Err(unavailable),
        None => Ok(output.stdout),
    }
}

/// Why `rex` failed, or None if it didn't.
fn rex_failure(status: ExitStatus, stderr: &[u8]) -> Option<Unavailable> {
    if status.code() == Some(NO_SERVER) {
        return Some(Unavailable::NotRunning);
    }
    failure("rex", status, stderr)
}

/// Why a program failed, in its own words if it said any, or None if it didn't.
fn failure(program: &str, status: ExitStatus, stderr: &[u8]) -> Option<Unavailable> {
    if status.success() {
        return None;
    }
    let stderr = String::from_utf8_lossy(stderr);
    Some(match stderr.trim() {
        "" => failed(program, &status.to_string()),
        stderr => failed(program, stderr),
    })
}

fn failed(program: &str, reason: &str) -> Unavailable {
    Unavailable::CantTell(format!("`{program}` failed: {reason}"))
}

fn timed_out(program: &str, timeout: Duration) -> Unavailable {
    Unavailable::CantTell(format!("`{program}` took over {} s", timeout.as_secs()))
}

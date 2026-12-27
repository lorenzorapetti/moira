//! The Rex client. It never starts Rex.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use signal_hook::iterator::Signals;

use crate::error::{Error, Kind};
use crate::process::{end_within, output_within};
use crate::xdg;

/// For both calls of `systemctl` together.
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(2);
const REX_TIMEOUT: Duration = Duration::from_secs(5);
/// Closing a tab waits until its programs have ended.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a new event stream gets to show its first event, and how often moira
/// causes one until then.
const LIVE_TRIES: u32 = 25;
const LIVE_RETRY: Duration = Duration::from_millis(200);
/// Reads the folders of tabs.
const TABS_SCRIPT: &str = include_str!("rex/tabs.lua");
/// Reads what runs in some tabs.
const PANES_SCRIPT: &str = include_str!("rex/panes.lua");
const CLOSE_SCRIPT: &str = include_str!("rex/close.lua");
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

/// An open tab with what runs in it.
#[derive(Clone, Deserialize)]
pub struct OpenTab {
    #[serde(rename = "window_id")]
    pub id: String,
    #[serde(default)]
    pub panes: Vec<Pane>,
}

#[derive(Clone, Deserialize)]
pub struct Pane {
    #[serde(rename = "block_id")]
    pub id: String,
    /// Where its program is. None too if that ended.
    pub folder: Option<PathBuf>,
    /// It isn't in a folder moira can know, such as on another machine.
    #[serde(default)]
    pub is_elsewhere: bool,
    /// What runs in the foreground, unless that is a shell or one of the `agents`.
    pub program: Option<String>,
    #[serde(default)]
    pub agents: Vec<Agent>,
}

/// A program that still runs and tells Rex what it does.
#[derive(Clone, Deserialize)]
pub struct Agent {
    pub app: Option<String>,
    /// Such as `working`. Rex's docs say to treat one they don't list as `idle`.
    pub state: String,
}

/// Reads those of the windows with these IDs that are still open.
pub fn open_tabs(windows: &[String]) -> Result<Vec<OpenTab>, Unavailable> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        tabs: Vec<OpenTab>,
    }
    let args = json!({ "windows": windows }).to_string();
    let stdout = call(&["do", "--json", "--args", &args, "--eval", PANES_SCRIPT])?;
    let answer: Answer = serde_json::from_slice(&stdout)
        .map_err(|error| Unavailable::CantTell(format!("can't read its tabs: {error}")))?;
    Ok(answer.tabs)
}

/// A window that is still open.
#[derive(Deserialize)]
pub struct NotClosed {
    #[serde(rename = "window_id")]
    pub id: String,
    pub reason: String,
}

/// Closes the windows with these IDs and ends what runs in them. Returns those it
/// couldn't close.
pub fn close(windows: &[&str]) -> Result<Vec<NotClosed>, Unavailable> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        failed: Vec<NotClosed>,
    }
    let args = json!({ "windows": windows }).to_string();
    let args = ["do", "--json", "--args", &args, "--eval", CLOSE_SCRIPT];
    let stdout = run(&args, Some(CLOSE_TIMEOUT))?;
    let answer: Answer = serde_json::from_slice(&stdout)
        .map_err(|error| Unavailable::CantTell(format!("can't read its answer: {error}")))?;
    Ok(answer.failed)
}

/// Runs an action of the user's Rex config and returns its result as JSON. It
/// has no time limit, because the action can wait for an answer in the palette.
pub fn run_action(name: &str, args: &Value) -> Result<Vec<u8>, Unavailable> {
    run(&["do", name, "--json", "--args", &args.to_string()], None)
}

/// A tab of Rex, which doesn't have to be a Tab.
#[derive(Deserialize)]
pub struct Window {
    #[serde(rename = "window_id")]
    pub id: String,
    pub session_id: String,
    /// Where the programs of its panes are, in the order of the layout. A pane
    /// without a running program has none, and neither has one on another machine.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// Whether it has such a pane without a folder.
    #[serde(default)]
    pub has_unknown: bool,
}

/// Reads every tab of Rex, or only what was just created and is still there.
pub fn windows(only: Option<&Created>) -> Result<Vec<Window>, Unavailable> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        tabs: Vec<Window>,
    }
    let args = only
        .map_or_else(|| json!({}), |created| json!(created))
        .to_string();
    let stdout = call(&["do", "--json", "--args", &args, "--eval", TABS_SCRIPT])?;
    let answer: Answer = serde_json::from_slice(&stdout)
        .map_err(|error| Unavailable::CantTell(format!("can't read its tabs: {error}")))?;
    Ok(answer.tabs)
}

/// A program connected to Rex, such as an app.
#[derive(Deserialize)]
pub struct Client {
    #[serde(rename = "client_id")]
    pub id: String,
    #[serde(default)]
    connection_state: String,
    #[serde(default)]
    info: ClientInfo,
}

#[derive(Default, Deserialize)]
struct ClientInfo {
    #[serde(default)]
    kind: String,
}

/// What Rex calls the kind of client that shows its tabs to the user.
const APP: &str = "app";

impl Client {
    pub fn is_connected(&self) -> bool {
        is_connected(&self.connection_state)
    }
}

/// Rex's docs say to treat a state they don't list as connected.
fn is_connected(state: &str) -> bool {
    state != "lost"
}

/// The apps that are clients of Rex, also those that lost their connection just now.
pub fn apps() -> Result<Vec<Client>, Unavailable> {
    #[derive(Deserialize)]
    struct Answer {
        clients: Option<Vec<Client>>,
    }
    let args = json!({ "kinds": [APP] }).to_string();
    let stdout = call(&["api", "call", "client.list", &args])?;
    let answer: Answer = serde_json::from_slice(&stdout)
        .map_err(|error| Unavailable::CantTell(format!("can't read its clients: {error}")))?;
    Ok(answer.clients.unwrap_or_default())
}

/// What the daemon wants to know of what happens in Rex, or that it has to end.
pub enum Event {
    AppJoined(Client),
    /// The connection of the client with this ID, which can be of any kind, dropped
    /// or is back.
    ConnectionChanged {
        client: String,
        is_connected: bool,
    },
    /// The client with this ID, which can be of any kind, is gone.
    ClientLeft(String),
    Created(Created),
    /// The window with this ID became the active one of its session.
    Activated(String),
    /// Someone asked the daemon to end, with this signal.
    Signal(i32),
}

/// What arrives while moira follows Rex.
enum Message {
    Event(Event),
    /// A line moira can't read or has no use for.
    Other,
}

/// Why nothing more arrives.
enum Over {
    Ended,
    Unreadable(io::Error),
}

/// A new tab, or a new session with all its tabs.
#[derive(Serialize)]
pub struct Created {
    session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    window_id: Option<String>,
}

impl Event {
    /// What a line of `rex events` says. A new session has its first tabs already,
    /// without an event for them.
    fn read(line: &[u8]) -> Option<Self> {
        let event: Value = serde_json::from_slice(line).ok()?;
        let text = |pointer| event.pointer(pointer).and_then(Value::as_str);
        let window = || text("/payload/event/payload/window_id").map(str::to_owned);
        Some(match (text("/type")?, text("/payload/event/type")) {
            ("session_created", _) => Self::Created(Created {
                session_id: text("/payload/session/session_id")?.to_owned(),
                window_id: None,
            }),
            ("session_event", Some("window_created")) => Self::Created(Created {
                session_id: text("/payload/session_id")?.to_owned(),
                window_id: Some(window()?),
            }),
            ("session_event", Some("active_window_changed")) => Self::Activated(window()?),
            ("client_joined", _) => {
                let client = Client::deserialize(event.pointer("/payload/client")?).ok()?;
                return (client.info.kind == APP).then_some(Self::AppJoined(client));
            }
            ("session_event", Some("client_connection_changed")) => Self::ConnectionChanged {
                client: text("/payload/event/payload/client_id")?.to_owned(),
                is_connected: text("/payload/event/payload/connection_state")
                    .is_none_or(is_connected),
            },
            ("client_left", _) => Self::ClientLeft(text("/payload/client_id")?.to_owned()),
            _ => return None,
        })
    }
}

/// The events of every session, as long as Rex runs. What `rex` says on stderr
/// goes to moira's own.
pub struct Events {
    rex: Child,
    /// Signals come in between, so that what Rex said before them counts.
    messages: Receiver<Result<Message, Over>>,
    /// The one that showed that events arrive.
    first: Option<Event>,
}

impl Events {
    /// Returns once events arrive, so that everything created from then on has one.
    /// The signals become events too.
    pub fn open(signals: Option<Signals>) -> Result<Self, Unavailable> {
        let mut rex = command(&["events", "--all", "--json"])?
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            // Ctrl-C is only for moira, which then stops it.
            .process_group(0)
            .spawn()
            .map_err(|error| failed("rex", &error.to_string()))?;
        let stdout = BufReader::new(rex.stdout.take().expect("stdout is piped"));
        let (sender, messages) = mpsc::channel();
        if let Some(signals) = signals {
            send_signals(signals, sender.clone());
        }
        // Always reading, because Rex could drop a client that is slow.
        thread::spawn(move || {
            for line in stdout.split(b'\n') {
                let message = line
                    .map(|line| Event::read(&line).map_or(Message::Other, Message::Event))
                    .map_err(Over::Unreadable);
                let is_over = message.is_err();
                if sender.send(message).is_err() || is_over {
                    return;
                }
            }
            // Nobody listens any more if this fails.
            let _ = sender.send(Err(Over::Ended));
        });
        let mut events = Self {
            rex,
            messages,
            first: None,
        };
        events.first = events.wait_until_live()?;
        Ok(events)
    }

    /// Rex doesn't say when the stream starts. But any other client is an event, so
    /// moira is one until the first event is there. Returns that one.
    fn wait_until_live(&mut self) -> Result<Option<Event>, Unavailable> {
        for _ in 0..LIVE_TRIES {
            // If this fails, the stream ends too and says why.
            let _ = find(&[]);
            match self.receive(LIVE_RETRY)? {
                Some(Message::Event(event)) => return Ok(Some(event)),
                Some(Message::Other) => return Ok(None),
                None => {}
            }
        }
        Err(Unavailable::CantTell("it sends no events".to_owned()))
    }

    /// Waits for the next event of use, or returns None at the timeout. The error is
    /// why the stream is over.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Event>, Unavailable> {
        if let Some(first) = self.first.take() {
            return Ok(Some(first));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.receive(left)? {
                Some(Message::Event(event)) => return Ok(Some(event)),
                Some(Message::Other) => {}
                None => return Ok(None),
            }
        }
    }

    /// Waits for the next message, or returns None at the timeout.
    fn receive(&mut self, timeout: Duration) -> Result<Option<Message>, Unavailable> {
        match self.messages.recv_timeout(timeout) {
            Ok(Ok(message)) => Ok(Some(message)),
            Ok(Err(over)) => Err(self.end(over)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(self.end(Over::Ended)),
        }
    }

    /// The events that are already there, without waiting for more.
    pub fn rest(&mut self) -> impl Iterator<Item = Event> {
        let events = self
            .messages
            .try_iter()
            .filter_map(|message| match message {
                Ok(Message::Event(event)) => Some(event),
                Ok(Message::Other) | Err(_) => None,
            });
        self.first.take().into_iter().chain(events)
    }

    /// Says why the stream is over, with what `rex` ended with.
    fn end(&mut self, over: Over) -> Unavailable {
        if let Over::Unreadable(error) = over {
            return failed("rex", &error.to_string());
        }
        match end_within(REX_TIMEOUT, &mut self.rex) {
            Err(error) => failed("rex", &error.to_string()),
            Ok(status) => status
                .and_then(|status| rex_failure(status, b""))
                .unwrap_or_else(|| Unavailable::CantTell("its event stream ended".to_owned())),
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        // It can have ended already.
        let _ = self.rex.kill();
        let _ = self.rex.wait();
    }
}

fn send_signals(mut signals: Signals, sender: Sender<Result<Message, Over>>) {
    thread::spawn(move || {
        for signal in signals.forever() {
            let message = Message::Event(Event::Signal(signal));
            if sender.send(Ok(message)).is_err() {
                break;
            }
        }
    });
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

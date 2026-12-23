//! A local HTTP server with prepared replies, behind the real adapters.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

/// Answers only the requests a test prepared. Any other one fails the test.
pub struct Server {
    pub url: String,
    shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
    /// By path, with the query. The last one stays.
    replies: HashMap<String, VecDeque<Reply>>,
    requests: Vec<Request>,
    unexpected: Vec<String>,
}

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: String,
    body: String,
}

#[derive(Clone, Debug)]
pub struct Request {
    /// With the method in front, unless it is `GET`, and the name of the
    /// GraphQL operation at the end, if it is one.
    pub path: String,
    pub authorization: Option<String>,
    /// Null without one.
    pub body: Value,
}

impl Server {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("open a local port");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Mutex::new(Shared::default()));
        let server = Self {
            url,
            shared: Arc::clone(&shared),
        };
        // It ends with the test's process.
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = Arc::clone(&shared);
                thread::spawn(move || answer(stream, &shared));
            }
        });
        server
    }

    /// Prepares the reply to this path. It replaces the one from before.
    pub fn reply(&self, path: &str, status: u16, body: &str) {
        self.reply_with(path, status, "", body);
    }

    /// The same with more headers, each ending in a line break.
    pub fn reply_with(&self, path: &str, status: u16, headers: &str, body: &str) {
        let reply = Reply::new(status, headers, body);
        let mut shared = self.shared.lock().unwrap();
        shared.replies.insert(path.to_owned(), [reply].into());
    }

    /// Prepares a reply for the next request only, before the ones there are.
    pub fn reply_once(&self, path: &str, status: u16, headers: &str, body: &str) {
        let reply = Reply::new(status, headers, body);
        let mut shared = self.shared.lock().unwrap();
        let replies = shared.replies.entry(path.to_owned()).or_default();
        replies.push_front(reply);
    }

    /// The requests since the last time this was asked.
    pub fn take_requests(&self) -> Vec<Request> {
        std::mem::take(&mut self.shared.lock().unwrap().requests)
    }

    /// The same, but only their paths in alphabetical order.
    pub fn take_paths(&self) -> Vec<String> {
        let requests = self.take_requests().into_iter();
        let mut paths: Vec<String> = requests.map(|request| request.path).collect();
        paths.sort_unstable();
        paths
    }
}

impl Reply {
    fn new(status: u16, headers: &str, body: &str) -> Self {
        Self {
            status,
            headers: headers.to_owned(),
            body: body.to_owned(),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // A second panic would abort the whole suite.
        if !thread::panicking() {
            let unexpected = &self.shared.lock().unwrap().unexpected;
            assert!(
                unexpected.is_empty(),
                "requests the test didn't prepare: {unexpected:?}"
            );
        }
    }
}

fn answer(mut stream: TcpStream, shared: &Mutex<Shared>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut lines = reader.by_ref().lines().map_while(Result::ok);
    let Some(first) = lines.next() else {
        return;
    };
    let headers: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
    let header = |wanted: &str| {
        headers.iter().find_map(|header| {
            let (name, value) = header.split_once(": ")?;
            name.eq_ignore_ascii_case(wanted).then(|| value.to_owned())
        })
    };
    let authorization = header("authorization");
    let length = header("content-length").map_or(0, |length| length.parse().unwrap());
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let first = first.strip_suffix(" HTTP/1.1").unwrap_or(&first);
    let mut path = first.strip_prefix("GET ").unwrap_or(first).to_owned();
    if let Some(operation) = body["operationName"].as_str() {
        path = format!("{path} {operation}");
    }
    let reply = {
        let mut shared = shared.lock().unwrap();
        let reply = shared.replies.get_mut(&path).and_then(|replies| {
            if replies.len() > 1 {
                return replies.pop_front();
            }
            replies.front().cloned()
        });
        if reply.is_none() {
            shared.unexpected.push(path.clone());
        }
        shared.requests.push(Request {
            path,
            authorization,
            body,
        });
        reply
    };
    let Reply {
        status,
        headers,
        body,
    } = reply.unwrap_or(Reply {
        status: 500,
        headers: String::new(),
        body: String::new(),
    });
    // The client can be gone by now.
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Some reason\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    );
}

const WORKSPACE: &str = "/api/public/v1/workspaces/01a00000-0000-7000-8000-000000000001";
const PROJECT_ID: &str = "01a00000-0000-7000-8000-000000000003";
pub const USER_ID: &str = "01a00000-0000-7000-8000-000000000002";
/// Somebody else in the workspace.
pub const COLLEAGUE_ID: &str = "01a00000-0000-7000-8000-000000000005";

/// Orbit's public API with the project `MOIRA`. My Issues there are MOIRA-9
/// (Todo), MOIRA-6 (In Progress), MOIRA-8 (Done) and MOIRA-5 (Cancelled). Its
/// replies follow the OpenAPI document of Orbit 0.6.0, and those with labels and
/// members what a newer Orbit says.
pub struct Orbit {
    pub server: Server,
}

impl Orbit {
    pub fn start() -> Self {
        let orbit = Self {
            server: Server::start(),
        };
        for (path, reply) in [
            (Self::ME.to_owned(), "me"),
            (Self::projects(), "projects"),
            (Self::statuses(), "statuses"),
            (Self::cycles(), "cycles"),
            (Self::labels(), "labels"),
            (Self::members(), "members"),
            (Self::mine(), "mine_1"),
            (format!("{}&cursor=page-2", Self::mine()), "mine_2"),
        ] {
            orbit.server.reply(&path, 200, &fixture(reply));
        }
        orbit
    }

    pub const ME: &str = "/api/public/v1/me";

    pub fn projects() -> String {
        format!("{WORKSPACE}/projects")
    }

    pub fn statuses() -> String {
        format!("{WORKSPACE}/projects/{PROJECT_ID}/statuses?limit=100")
    }

    pub fn cycles() -> String {
        format!("{WORKSPACE}/projects/{PROJECT_ID}/cycles")
    }

    /// The names of the labels.
    pub fn labels() -> String {
        format!("{WORKSPACE}/projects/{PROJECT_ID}/labels?limit=100")
    }

    /// The names of the members of the workspace.
    pub fn members() -> String {
        format!("{WORKSPACE}/members?limit=100")
    }

    /// The first page of my Issues.
    pub fn mine() -> String {
        format!("{WORKSPACE}/tasks?project_id={PROJECT_ID}&assignee_id={USER_ID}&limit=100")
    }

    /// Everybody's Issues.
    pub fn every() -> String {
        format!("{WORKSPACE}/tasks?project_id={PROJECT_ID}&limit=100")
    }

    /// Everybody's Issues are MOIRA-9, which is mine, MOIRA-20 of a colleague and
    /// MOIRA-3, which is done.
    pub fn has_every_issue(&self) {
        let mine = Self::issue_9("Todo", &[USER_ID]);
        let mut other = Self::issue_9("Todo", &[COLLEAGUE_ID]);
        other["identifier"] = json!("MOIRA-20");
        other["url"] = json!("https://orbit.example.com/tasks/20");
        other["title"] = json!("Rename the crate");
        let done: Value = serde_json::from_str(&fixture("task_3")).unwrap();
        let reply = json!({"items": [mine, other, done], "next_cursor": null});
        self.server.reply(&Self::every(), 200, &reply.to_string());
    }

    pub fn issue(key: &str) -> String {
        format!("{WORKSPACE}/tasks/{key}")
    }

    /// A request that changes this Issue.
    pub fn change(key: &str) -> String {
        format!("PATCH {}", Self::issue(key))
    }

    /// The ID of the state with this name in the fixtures.
    pub fn state(name: &str) -> String {
        let states: Value = serde_json::from_str(&fixture("statuses")).unwrap();
        let mut states = states["items"].as_array().unwrap().iter();
        let state = states.find(|state| state["name"] == name).unwrap();
        state["id"].as_str().unwrap().to_owned()
    }

    /// MOIRA-9 as Orbit describes it, in this state and with these assignees.
    pub fn issue_9(state: &str, assignees: &[&str]) -> Value {
        let mine: Value = serde_json::from_str(&fixture("mine_1")).unwrap();
        let mut issue = mine["items"][0].clone();
        issue["status_id"] = json!(Self::state(state));
        issue["assignee_ids"] = json!(assignees);
        issue
    }

    /// MOIRA-9 is in this state and has these assignees. A change puts it In
    /// Progress and adds me.
    pub fn has_issue_9_in(&self, state: &str, assignees: &[&str]) {
        let issue = Self::issue_9(state, assignees).to_string();
        self.server.reply(&Self::issue("MOIRA-9"), 200, &issue);
        let mut all = assignees.to_vec();
        if !all.contains(&USER_ID) {
            all.push(USER_ID);
        }
        let changed = Self::issue_9("In Progress", &all).to_string();
        self.server.reply(&Self::change("MOIRA-9"), 200, &changed);
    }

    /// The bodies of the changes to MOIRA-9 since the requests were last taken.
    pub fn take_changes(&self) -> Vec<Value> {
        let requests = self.server.take_requests().into_iter();
        requests
            .filter(|request| request.path == Self::change("MOIRA-9"))
            .map(|request| request.body)
            .collect()
    }

    /// MOIRA-3, which is done and isn't mine, can be read too.
    pub fn has_issue_3(&self) {
        let path = Self::issue("MOIRA-3");
        self.server.reply(&path, 200, &fixture("task_3"));
    }

    /// MOIRA-9, which is mine and in Todo, can be read alone and started.
    pub fn has_issue_9(&self) {
        self.has_issue_9_in("Todo", &[USER_ID]);
    }

    /// Orbit answers this request with one of its errors.
    pub fn fails(&self, path: &str, status: u16, reply: &str) {
        self.server.reply(path, status, &fixture(reply));
    }
}

/// A reply of Orbit's, from `tests/fixtures/orbit`.
pub fn fixture(name: &str) -> String {
    read_fixture("orbit", name)
}

fn read_fixture(service: &str, name: &str) -> String {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    fs::read_to_string(format!("{folder}/{service}/{name}.json")).expect("read the fixture")
}

/// Linear's GraphQL API with the teams `ENG` and `OPS`. My Issues there are
/// ENG-12 (Todo), OPS-7 (In Progress), ENG-3 (Done) and ENG-4 (Duplicate). Its
/// replies follow Linear's public schema.
pub struct Linear {
    pub server: Server,
}

impl Linear {
    pub fn start() -> Self {
        let linear = Self {
            server: Server::start(),
        };
        linear.replies("Issues", "mine");
        linear
    }

    /// A request for this operation.
    pub fn operation(name: &str) -> String {
        format!("POST /graphql {name}")
    }

    /// Linear answers this operation with this fixture.
    pub fn replies(&self, operation: &str, reply: &str) {
        let reply = Self::fixture(reply).to_string();
        self.server.reply(&Self::operation(operation), 200, &reply);
    }

    pub fn fixture(name: &str) -> Value {
        serde_json::from_str(&read_fixture("linear", name)).expect("the fixture is JSON")
    }

    /// The variables of the requests for this operation since they were last taken.
    pub fn take_variables(&self, operation: &str) -> Vec<Value> {
        let requests = self.server.take_requests().into_iter();
        requests
            .filter(|request| request.path == Self::operation(operation))
            .map(|request| request.body["variables"].clone())
            .collect()
    }
}

/// GitHub's GraphQL API with the repository `acme/shop`. My Issues there are
/// #42 (Todo), #12 (In progress), #9 (open, without a planning status), #3
/// (Done), #4 (Not planned) and #6 (Duplicate). Of three branches asked for
/// together, the first has the open PR #51, the second the merged PR #47 and the
/// last none. Its replies were recorded, and then the names, titles and numbers
/// replaced. The last update, the labels and the assignees of #42 were added by hand.
pub struct Github {
    pub server: Server,
}

impl Github {
    pub fn start() -> Self {
        let github = Self {
            server: Server::start(),
        };
        github.replies("Viewer", "viewer");
        github.replies("Issues", "mine");
        github.replies("PullRequests", "pull_requests");
        github
    }

    /// A request for this operation.
    pub fn operation(name: &str) -> String {
        format!("POST /graphql {name}")
    }

    /// GitHub answers this operation with this fixture.
    pub fn replies(&self, operation: &str, reply: &str) {
        self.answers(operation, &Self::fixture(reply));
    }

    pub fn answers(&self, operation: &str, reply: &Value) {
        let reply = reply.to_string();
        self.server.reply(&Self::operation(operation), 200, &reply);
    }

    pub fn fixture(name: &str) -> Value {
        serde_json::from_str(&read_fixture("github", name)).expect("the fixture is JSON")
    }

    /// The variables of the requests for this operation since they were last taken.
    pub fn take_variables(&self, operation: &str) -> Vec<Value> {
        let requests = self.server.take_requests().into_iter();
        requests
            .filter(|request| request.path == Self::operation(operation))
            .map(|request| request.body["variables"].clone())
            .collect()
    }
}

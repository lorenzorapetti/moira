//! A local HTTP server with prepared replies, behind the real adapters.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::Value;

/// Answers only the requests a test prepared. Any other one fails the test.
pub struct Server {
    pub url: String,
    shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
    /// By path, with the query.
    replies: HashMap<String, Reply>,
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
    pub path: String,
    pub authorization: Option<String>,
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
        let reply = Reply {
            status,
            headers: headers.to_owned(),
            body: body.to_owned(),
        };
        let mut shared = self.shared.lock().unwrap();
        shared.replies.insert(path.to_owned(), reply);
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
    let mut lines = BufReader::new(stream.try_clone().unwrap())
        .lines()
        .map_while(Result::ok);
    let Some(first) = lines.next() else {
        return;
    };
    let headers: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
    let authorization = headers.iter().find_map(|header| {
        let (name, value) = header.split_once(": ")?;
        (name.eq_ignore_ascii_case("authorization")).then(|| value.to_owned())
    });
    let path = first
        .strip_prefix("GET ")
        .and_then(|rest| rest.strip_suffix(" HTTP/1.1"))
        .unwrap_or(&first)
        .to_owned();
    let reply = {
        let mut shared = shared.lock().unwrap();
        let reply = shared.replies.get(&path).cloned();
        if reply.is_none() {
            shared.unexpected.push(path.clone());
        }
        shared.requests.push(Request {
            path,
            authorization,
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
const USER_ID: &str = "01a00000-0000-7000-8000-000000000002";

/// Orbit's public API with the project `MOIRA`. My Issues there are MOIRA-9
/// (Todo), MOIRA-6 (In Progress), MOIRA-8 (Done) and MOIRA-5 (Cancelled). Its
/// replies follow the OpenAPI document of Orbit 0.6.0.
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

    /// The first page of my Issues.
    pub fn mine() -> String {
        format!("{WORKSPACE}/tasks?project_id={PROJECT_ID}&assignee_id={USER_ID}&limit=100")
    }

    pub fn issue(key: &str) -> String {
        format!("{WORKSPACE}/tasks/{key}")
    }

    /// MOIRA-3, which is done and isn't mine, can be read too.
    pub fn has_issue_3(&self) {
        let path = Self::issue("MOIRA-3");
        self.server.reply(&path, 200, &fixture("task_3"));
    }

    /// MOIRA-9, which is mine and in Todo, can be read alone.
    pub fn has_issue_9(&self) {
        let mine: Value = serde_json::from_str(&fixture("mine_1")).expect("the fixture is JSON");
        let path = Self::issue("MOIRA-9");
        self.server.reply(&path, 200, &mine["items"][0].to_string());
    }

    /// Orbit answers this request with one of its errors.
    pub fn fails(&self, path: &str, status: u16, reply: &str) {
        self.server.reply(path, status, &fixture(reply));
    }
}

/// A reply of Orbit's, from `tests/fixtures/orbit`.
pub fn fixture(name: &str) -> String {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/orbit");
    fs::read_to_string(format!("{folder}/{name}.json")).expect("read the fixture")
}

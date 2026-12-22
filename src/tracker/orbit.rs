//! Orbit, through its public REST API.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{self, Time};
use crate::config::{Account, BaseUrl, StateKind, Text};
use crate::error::{Error, Kind};
use crate::http::Client;
use crate::token::Token;
use crate::tracker::{Issue, Tracker};

/// How long the facts below are used before Orbit is asked again.
const FACTS_LAST: Time = 24 * 60 * 60 * 1000;

pub struct Orbit {
    client: Client,
    /// Locked also while Orbit is asked for a fact, so that it is asked once.
    facts: Mutex<Facts>,
}

/// What rarely changes, kept between runs.
#[derive(Clone, Default, Deserialize, Serialize)]
struct Facts {
    me: Option<Dated<Me>>,
    /// The project IDs by key, in upper case.
    projects: Option<Dated<BTreeMap<String, String>>>,
    /// By project ID and then by the state's own ID.
    states: BTreeMap<String, Dated<BTreeMap<String, State>>>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Dated<T> {
    read_at: Time,
    value: T,
}

#[derive(Clone, Deserialize, Serialize)]
struct Me {
    workspace_id: String,
    user_id: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct State {
    name: String,
    kind: StateKind,
}

#[derive(Deserialize)]
struct Page<T> {
    items: Vec<T>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct MeReply {
    workspace: WithId,
    /// Missing for the token of a service account.
    user: Option<WithId>,
}

#[derive(Deserialize)]
struct WithId {
    id: String,
}

#[derive(Deserialize)]
struct Project {
    id: String,
    key: String,
}

#[derive(Deserialize)]
struct Status {
    id: String,
    name: String,
    category: String,
}

#[derive(Deserialize)]
struct Task {
    project_id: String,
    status_id: String,
    title: String,
    identifier: String,
    url: String,
}

impl<T> Dated<T> {
    fn new(value: T) -> Self {
        let read_at = clock::now();
        Self { read_at, value }
    }

    /// Also false for a date in the future, from a clock that was wrong.
    fn is_fresh(&self) -> bool {
        let age = clock::now().checked_sub(self.read_at);
        age.is_some_and(|age| age < FACTS_LAST)
    }
}

impl Orbit {
    pub fn new(account: &Account, token: &Token, facts: Option<Value>) -> Self {
        let origin = account.base_url.as_ref().map_or("", BaseUrl::as_str);
        let base_url = format!("{}/api/public/v1", origin.trim_end_matches('/'));
        // Facts it can't read are only read again.
        let facts = facts.and_then(|facts| serde_json::from_value(facts).ok());
        Self {
            client: Client::new("Orbit", base_url, token),
            facts: Mutex::new(facts.unwrap_or_default()),
        }
    }

    fn lock_facts(&self) -> MutexGuard<'_, Facts> {
        self.facts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Uses the facts. An error forgets them all if they can be the reason,
    /// such as a workspace that is gone.
    fn with_facts<T>(&self, ask: impl FnOnce(&mut Facts) -> Result<T, Error>) -> Result<T, Error> {
        let mut facts = self.lock_facts();
        let answer = ask(&mut facts);
        if let Err(error) = &answer {
            forget_wrong(&mut facts, error);
        }
        answer
    }

    fn me(&self) -> Result<Me, Error> {
        self.with_facts(|facts| {
            if let Some(me) = facts.me.as_ref().filter(|me| me.is_fresh()) {
                return Ok(me.value.clone());
            }
            let reply: MeReply = self.client.get("/me", &[]).map_err(|error| Error {
                // It is always there, so this is no Orbit.
                kind: match error.kind {
                    Kind::NotFound => Kind::Unavailable,
                    kind => kind,
                },
                ..error
            })?;
            let user = reply.user.ok_or_else(|| {
                let message = "this is the Orbit token of a service account, use a personal one";
                Error::new(Kind::Auth, message)
            })?;
            let me = Me {
                workspace_id: reply.workspace.id,
                user_id: user.id,
            };
            facts.me = Some(Dated::new(me.clone()));
            Ok(me)
        })
    }

    /// The ID of the project with this key.
    fn project(&self, me: &Me, key: &str) -> Result<String, Error> {
        let key = key.to_uppercase();
        self.with_facts(|facts| {
            let known = facts.projects.as_ref().filter(|known| known.is_fresh());
            if let Some(id) = known.and_then(|known| known.value.get(&key)) {
                return Ok(Some(id.clone()));
            }
            let path = format!("/workspaces/{}/projects", me.workspace_id);
            let projects: Vec<Project> = self.pages(&path, &[], "workspace of this token")?;
            let projects = projects.into_iter();
            let projects: BTreeMap<_, _> = projects
                .map(|project| (project.key.to_uppercase(), project.id))
                .collect();
            let id = projects.get(&key).cloned();
            facts.projects = Some(Dated::new(projects));
            Ok(id)
        })?
        .ok_or_else(|| not_found(&format!("project {key}")))
    }

    /// The state with this ID. An unknown one is a reason to read them early.
    fn state(&self, me: &Me, project: &str, id: &str) -> Result<State, Error> {
        self.with_facts(|facts| {
            let known = facts.states.get(project).filter(|known| known.is_fresh());
            if let Some(state) = known.and_then(|known| known.value.get(id)) {
                return Ok(state.clone());
            }
            let path = format!(
                "/workspaces/{}/projects/{project}/statuses",
                me.workspace_id
            );
            let what = format!("project {project}");
            let statuses: Vec<Status> = self.pages(&path, &[("limit", "100")], &what)?;
            let states: BTreeMap<_, _> = statuses.into_iter().map(Status::into_state).collect();
            let state = states.get(id).cloned();
            facts.states.insert(project.to_owned(), Dated::new(states));
            state.ok_or_else(|| {
                let message = "Orbit has an Issue in a state it doesn't list, try again";
                Error::new(Kind::Unavailable, message)
            })
        })
    }

    /// Reads `what` is at this path. Orbit doesn't tell what is missing from
    /// what the token can't see.
    fn read<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        what: &str,
    ) -> Result<T, Error> {
        self.client
            .get(path, query)
            .map_err(|error| match error.kind {
                Kind::NotFound => not_found(what),
                _ => error,
            })
    }

    /// Everything in a list of `what`, page by page.
    fn pages<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        what: &str,
    ) -> Result<Vec<T>, Error> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut query = query.to_vec();
            query.extend(cursor.as_deref().map(|cursor| ("cursor", cursor)));
            let page: Page<T> = self.read(path, &query, what)?;
            all.extend(page.items);
            // The same cursor again would never end.
            if page.next_cursor.is_none() || page.next_cursor == cursor {
                return Ok(all);
            }
            cursor = page.next_cursor;
        }
    }

    /// The Issues of these projects, of one assignee or of everybody.
    fn list(&self, scope: &[Text], only_mine: bool) -> Result<Vec<Issue>, Error> {
        let me = self.me()?;
        let path = format!("/workspaces/{}/tasks", me.workspace_id);
        let mut issues = Vec::new();
        for key in scope {
            let project = self.project(&me, key.as_str())?;
            let mut query = vec![("project_id", project.as_str())];
            if only_mine {
                query.push(("assignee_id", &me.user_id));
            }
            query.push(("limit", "100"));
            let what = format!("project {}", key.as_str().to_uppercase());
            let tasks: Vec<Task> = self
                .pages(&path, &query, &what)
                .inspect_err(|error| forget_wrong(&mut self.lock_facts(), error))?;
            for task in tasks {
                issues.push(self.issue(&me, task)?);
            }
        }
        Ok(issues)
    }

    fn issue(&self, me: &Me, task: Task) -> Result<Issue, Error> {
        let state = self.state(me, &task.project_id, &task.status_id)?;
        Ok(Issue {
            key: task.identifier,
            title: task.title,
            url: task.url,
            state: state.name,
            native_kind: state.kind,
        })
    }
}

impl Tracker for Orbit {
    fn get(&self, key: &str) -> Result<Issue, Error> {
        let me = self.me()?;
        let path = format!("/workspaces/{}/tasks/{key}", me.workspace_id);
        let task = self.read(&path, &[], &format!("Issue {key}"))?;
        self.issue(&me, task)
    }

    fn list_mine(&self, scope: &[Text]) -> Result<Vec<Issue>, Error> {
        self.list(scope, true)
    }

    fn list_all(&self, scope: &[Text]) -> Result<Vec<Issue>, Error> {
        self.list(scope, false)
    }

    fn facts(&self) -> Value {
        serde_json::to_value(&*self.lock_facts()).unwrap_or_default()
    }
}

impl Status {
    fn into_state(self) -> (String, State) {
        let kind = match self.category.as_str() {
            "started" => StateKind::Started,
            "completed" => StateKind::Done,
            "cancelled" | "duplicate" => StateKind::Cancelled,
            // `unstarted`, or one a newer Orbit added.
            _ => StateKind::Open,
        };
        let name = self.name;
        (self.id, State { name, kind })
    }
}

/// Forgets the facts if they can be the reason for this error: the token can
/// belong to somebody else by now, or a project be gone.
fn forget_wrong(facts: &mut Facts, error: &Error) {
    if matches!(error.kind, Kind::Auth | Kind::NotFound) {
        *facts = Facts::default();
    }
}

fn not_found(what: &str) -> Error {
    let message = format!("Orbit has no {what}, or the token has no access to it");
    Error::new(Kind::NotFound, message)
}

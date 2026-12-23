//! Orbit, through its public REST API.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{self, Time};
use crate::config::{BaseUrl, StateKind, Text, TrackerOf};
use crate::error::{Error, Kind};
use crate::http::{Budget, Client, Limit};
use crate::start::{self, Rules, Skip, Started};
use crate::token::Token;
use crate::tracker::facts::{Dated, forget_wrong};
use crate::tracker::{Extra, Issue, Position, Priority, State, Tracker};

/// How long a list of names is left alone after it was asked for, even if it lacks
/// an ID or couldn't be read.
const NAMES_REST: Time = 10 * 60 * 1000;

pub struct Orbit {
    client: Client,
    /// The keys of its projects.
    scope: Vec<Text>,
    /// Locked also while Orbit is asked for a fact, so that it is asked once.
    facts: Mutex<Facts>,
}

/// What rarely changes, kept between runs.
#[derive(Clone, Default, Deserialize, Serialize)]
struct Facts {
    me: Option<Dated<Me>>,
    /// The project IDs by key, in upper case.
    projects: Option<Dated<BTreeMap<String, String>>>,
    /// By project ID.
    states: BTreeMap<String, Dated<Vec<State>>>,
    /// The ID of the current cycle, if there is one, by project ID. Not kept between
    /// runs, because the next cycle can begin at any time.
    #[serde(skip)]
    current_cycles: BTreeMap<String, Option<String>>,
    /// The names of labels and of members by their IDs, by the path of their list.
    #[serde(default)]
    names: BTreeMap<String, Dated<BTreeMap<String, String>>>,
    /// When the lists of names were asked for last, by their path, whatever came of
    /// it. An ID nobody knows, or a list this token can't read, isn't a reason to ask
    /// at every refresh.
    #[serde(default)]
    names_asked_at: BTreeMap<String, Time>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Me {
    workspace_id: String,
    user_id: String,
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
    position: f64,
}

/// A label of a project.
#[derive(Deserialize)]
struct Label {
    id: String,
    name: String,
}

/// A member of the workspace.
#[derive(Deserialize)]
struct Member {
    user_id: String,
    display_name: String,
}

/// Something with a name that tasks know by its ID.
trait Named {
    fn into_id_and_name(self) -> (String, String);
}

impl Named for Label {
    fn into_id_and_name(self) -> (String, String) {
        (self.id, self.name)
    }
}

impl Named for Member {
    fn into_id_and_name(self) -> (String, String) {
        (self.user_id, self.display_name)
    }
}

#[derive(Deserialize)]
struct Cycle {
    id: String,
    /// As in RFC 3339, like the end.
    starts_at: String,
    /// The first moment after it.
    ends_at: String,
}

#[derive(Clone, Deserialize)]
struct Task {
    project_id: String,
    status_id: String,
    /// Missing in an Orbit without cycles.
    cycle_id: Option<String>,
    title: String,
    identifier: String,
    url: String,
    assignee_ids: Vec<String>,
    #[serde(default)]
    label_ids: Vec<String>,
    /// Such as `high`, or `none`.
    #[serde(default)]
    priority: Option<String>,
    /// As in RFC 3339.
    #[serde(default)]
    updated_at: Option<String>,
    /// Another one after each change.
    version: u64,
}

/// What a Start changes in a task. What is missing stays.
#[derive(Serialize)]
struct Change<'a> {
    /// Orbit refuses the change if the task has another one by now.
    expected_version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_id: Option<&'a str>,
    /// All of them, since they replace the old ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    assignee_ids: Option<Vec<&'a str>>,
}

impl Orbit {
    pub fn new(
        tracker: &TrackerOf,
        token: &Token,
        facts: Option<Value>,
        limit: Option<Limit>,
    ) -> Self {
        let origin = tracker
            .account
            .base_url
            .as_ref()
            .map_or("", BaseUrl::as_str);
        let base_url = format!("{}/api/public/v1", origin.trim_end_matches('/'));
        let authorization = format!("Bearer {}", token.secret());
        // Facts it can't read are only read again.
        let facts = facts.and_then(|facts| serde_json::from_value(facts).ok());
        Self {
            // Its budget is one of requests per minute.
            client: Client::new("Orbit", base_url, authorization, limit, &[]),
            scope: tracker.scope.to_vec(),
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
            forget_wrong(&mut *facts, error);
        }
        answer
    }

    fn me(&self) -> Result<Me, Error> {
        self.with_facts(|facts| {
            if let Some(me) = facts.me.as_ref().and_then(Dated::fresh) {
                return Ok(me.clone());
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
            let known = facts.projects.as_ref().and_then(Dated::fresh);
            if let Some(id) = known.and_then(|known| known.get(&key)) {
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

    /// The state with this ID.
    fn state(&self, me: &Me, project: &str, id: &str) -> Result<State, Error> {
        let with_id = |states: &[State]| states.iter().find(|state| state.id == id).cloned();
        self.find_state(me, project, with_id)?.ok_or_else(|| {
            let message = "Orbit has an Issue in a state it doesn't list, try again";
            Error::new(Kind::Conflict, message)
        })
    }

    /// The state `find` chooses among those of a project. If it finds none, that
    /// is a reason to read them early.
    fn find_state(
        &self,
        me: &Me,
        project: &str,
        find: impl Fn(&[State]) -> Option<State>,
    ) -> Result<Option<State>, Error> {
        self.with_facts(|facts| {
            let known = facts.states.get(project).and_then(Dated::fresh);
            if let Some(state) = known.and_then(|known| find(known)) {
                return Ok(Some(state));
            }
            let path = format!(
                "/workspaces/{}/projects/{project}/statuses",
                me.workspace_id
            );
            let what = format!("project {project}");
            let statuses: Vec<Status> = self.pages(&path, &[("limit", "100")], &what)?;
            let states: Vec<State> = statuses.into_iter().map(Status::into_state).collect();
            let state = find(&states);
            facts.states.insert(project.to_owned(), Dated::new(states));
            Ok(state)
        })
    }

    /// The ID of the project's cycle that goes on now, if there is one.
    fn current_cycle(&self, me: &Me, project: &str) -> Result<Option<String>, Error> {
        self.with_facts(|facts| {
            if let Some(known) = facts.current_cycles.get(project) {
                return Ok(known.clone());
            }
            let path = format!("/workspaces/{}/projects/{project}/cycles", me.workspace_id);
            let cycles: Result<Vec<Cycle>, Error> = self.pages(&path, &[], "cycles");
            let cycles = match cycles {
                // An older Orbit has none, and a token that can't see them is still good
                // for the Issues.
                Err(error) if matches!(error.kind, Kind::NotFound | Kind::Auth) => Vec::new(),
                cycles => cycles?,
            };
            let now = clock::now();
            let current = cycles.into_iter().find(|cycle| cycle.is_on(now));
            let current = current.map(|cycle| cycle.id);
            let cycles = &mut facts.current_cycles;
            cycles.insert(project.to_owned(), current.clone());
            Ok(current)
        })
    }

    /// The names of what has these IDs in the list at this path, in their order. What
    /// Orbit doesn't name is left out. It reads the list for an ID it doesn't know yet,
    /// unless it asked a short while ago. The names are only for show, so a list that
    /// can't be read, by this token or right now, leaves the names it had and is no
    /// error.
    fn names<T: Named + DeserializeOwned>(&self, path: &str, ids: &[String]) -> Vec<String> {
        if ids.is_empty() {
            return Vec::new();
        }
        let mut facts = self.lock_facts();
        let known = facts.names.get(path).and_then(Dated::fresh);
        let knows_all = known.is_some_and(|known| ids.iter().all(|id| known.contains_key(id)));
        let now = clock::now();
        let asked_at = facts.names_asked_at.get(path);
        // A time in the future comes from a clock that was wrong.
        let age = asked_at.map(|at| now.checked_sub(*at).unwrap_or(Time::MAX));
        if !knows_all && age.is_none_or(|age| age >= NAMES_REST) {
            facts.names_asked_at.insert(path.to_owned(), now);
            let listed: Result<Vec<T>, Error> = self.pages(path, &[("limit", "100")], "names");
            if let Ok(listed) = listed {
                let names = listed.into_iter().map(Named::into_id_and_name).collect();
                facts.names.insert(path.to_owned(), Dated::new(names));
            }
        }
        let known = facts.names.get(path).map(Dated::value);
        let names = ids.iter().filter_map(|id| known?.get(id).cloned());
        names.collect()
    }

    /// What else there is to show about a task.
    fn extra(&self, me: &Me, task: &Task) -> Extra {
        let workspace = format!("/workspaces/{}", me.workspace_id);
        let labels = format!("{workspace}/projects/{}/labels", task.project_id);
        let members = format!("{workspace}/members");
        Extra {
            priority: match task.priority.as_deref() {
                Some("urgent") => Some(Priority::Urgent),
                Some("high") => Some(Priority::High),
                Some("medium") => Some(Priority::Medium),
                Some("low") => Some(Priority::Low),
                // `none`, or one a newer Orbit added.
                _ => None,
            },
            updated_at: task.updated_at.as_deref().and_then(clock::parse),
            labels: self.names::<Label>(&labels, &task.label_ids),
            assignees: self.names::<Member>(&members, &task.assignee_ids),
        }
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

    /// The Issues of the projects, of one assignee or of everybody.
    fn list(&self, only_mine: bool) -> Result<Vec<Issue>, Error> {
        let me = self.me()?;
        let path = format!("/workspaces/{}/tasks", me.workspace_id);
        let mut issues = Vec::new();
        for key in &self.scope {
            let project = self.project(&me, key.as_str())?;
            let mut query = vec![("project_id", project.as_str())];
            if only_mine {
                query.push(("assignee_id", &me.user_id));
            }
            query.push(("limit", "100"));
            let what = format!("project {}", key.as_str().to_uppercase());
            let tasks: Vec<Task> = self
                .pages(&path, &query, &what)
                .inspect_err(|error| forget_wrong(&mut *self.lock_facts(), error))?;
            for task in tasks {
                issues.push(self.issue(&me, task)?);
            }
        }
        Ok(issues)
    }

    fn issue(&self, me: &Me, task: Task) -> Result<Issue, Error> {
        let state = self.state(me, &task.project_id, &task.status_id)?;
        let current_cycle = self.current_cycle(me, &task.project_id)?;
        let extra = self.extra(me, &task);
        Ok(task.into_issue(state, current_cycle.as_deref(), extra))
    }

    fn task(&self, me: &Me, key: &str) -> Result<Task, Error> {
        self.read(&task_path(me, key), &[], &format!("Issue {key}"))
    }

    /// Makes the change, and returns the task as it is then. An error forgets
    /// the facts that can be the reason, such as a state that is gone.
    fn change(&self, me: &Me, key: &str, project: &str, change: &Change) -> Result<Task, Error> {
        let changed = self.client.patch(&task_path(me, key), change);
        changed.map_err(|error| {
            let mut facts = self.lock_facts();
            forget_wrong(&mut *facts, &error);
            if error.kind == Kind::Conflict {
                facts.states.remove(project);
            }
            match error.kind {
                Kind::NotFound => not_found(&format!("Issue {key}")),
                _ => error,
            }
        })
    }

    /// Reads the Issue and Starts it once.
    fn try_start(&self, me: &Me, key: &str, rules: &Rules) -> Result<Started, Error> {
        let task = self.task(me, key)?;
        let state = self.state(me, &task.project_id, &task.status_id)?;
        let current_cycle = self.current_cycle(me, &task.project_id)?;
        let is_mine = task.assignee_ids.contains(&me.user_id);
        let stays_assigned = is_mine.then_some(Skip::AlreadyMine);
        let plan = rules.plan(&state, stays_assigned, || {
            self.find_state(me, &task.project_id, |states| rules.target(states))
        })?;
        let extra = self.extra(me, &task);
        let issue = task
            .clone()
            .into_issue(state, current_cycle.as_deref(), extra);
        Ok(plan.follow(issue, |target, assigns| {
            let assignees = task.assignee_ids.iter().chain([&me.user_id]);
            let change = Change {
                expected_version: task.version,
                status_id: target.map(|state| &*state.id),
                assignee_ids: assigns.then(|| assignees.map(String::as_str).collect()),
            };
            let task = self.change(me, key, &task.project_id, &change)?;
            Ok(self.issue(me, task).ok())
        }))
    }
}

fn task_path(me: &Me, key: &str) -> String {
    format!("/workspaces/{}/tasks/{key}", me.workspace_id)
}

impl Task {
    /// `current_cycle` is the one of its project.
    fn into_issue(self, state: State, current_cycle: Option<&str>, extra: Extra) -> Issue {
        let cycle = self.cycle_id.as_deref();
        Issue {
            is_in_current_cycle: current_cycle.map(|current| cycle == Some(current)),
            key: self.identifier,
            title: self.title,
            url: self.url,
            state: state.name,
            native_kind: state.kind,
            position: Some(state.position),
            extra,
        }
    }
}

impl Tracker for Orbit {
    fn get(&self, key: &str) -> Result<Issue, Error> {
        let me = self.me()?;
        let task = self.task(&me, key)?;
        self.issue(&me, task)
    }

    fn list_mine(&self) -> Result<Vec<Issue>, Error> {
        self.list(true)
    }

    fn list_all(&self) -> Result<Vec<Issue>, Error> {
        self.list(false)
    }

    fn start(&self, key: &str, rules: &Rules) -> Result<Started, Error> {
        let me = self.me()?;
        start::retry_conflict(|| self.try_start(&me, key, rules))
    }

    fn budget(&self) -> Option<Budget> {
        self.client.budget()
    }

    fn facts(&self) -> Value {
        serde_json::to_value(&*self.lock_facts()).unwrap_or_default()
    }
}

impl Cycle {
    fn is_on(&self, now: Time) -> bool {
        let bounds = (clock::parse(&self.starts_at), clock::parse(&self.ends_at));
        matches!(bounds, (Some(start), Some(end)) if start <= now && now < end)
    }
}

impl Status {
    fn into_state(self) -> State {
        let kind = match self.category.as_str() {
            "started" => StateKind::Started,
            "completed" => StateKind::Done,
            "cancelled" | "duplicate" => StateKind::Cancelled,
            // `unstarted`, or one a newer Orbit added.
            _ => StateKind::Open,
        };
        State {
            id: self.id,
            name: self.name,
            kind,
            position: Position::new(self.position),
        }
    }
}

fn not_found(what: &str) -> Error {
    Error::not_found("Orbit", what)
}

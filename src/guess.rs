//! `moira link --guess`: looks for the Issues of the Worktrees without a stored Issue
//! Link. It stores no link itself and only reads from the Tracker and the Forge.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::cache::TrackerFile;
use crate::cache::forge::ForgeFile;
use crate::clock;
use crate::config::{Config, TrackerOf};
use crate::error::{Error, Kind};
use crate::forge::github::Github;
use crate::forge::{ForgeOf, PullRequest, Repository};
use crate::http::Limit;
use crate::issue_key::{KeyFormat, Place};
use crate::links;
use crate::project;
use crate::state::Store;
use crate::tracker::{self, Issue, Tracker};
use crate::wt::Wt;

/// How long the Tracker, and then the Forge, may be asked.
const TIME: Duration = Duration::from_secs(60);

/// What came of looking. Every branch is in `matches` or in `unmatched`.
#[derive(Serialize)]
pub struct Guesses {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub matches: Vec<Match>,
    pub unmatched: Vec<Unmatched>,
    /// The keys that were no match, because the Tracker doesn't have them.
    pub not_found: Vec<NotFound>,
    /// Why the Tracker or the Forge couldn't be asked for everything.
    pub errors: Vec<Error>,
    /// Whether moira runs in the Project.
    #[serde(skip)]
    pub is_current: bool,
}

/// The Issue a Worktree seems to be for.
#[derive(Serialize)]
pub struct Match {
    pub branch: String,
    pub key: String,
    /// None if the Tracker couldn't be asked, so that it may not have the Issue.
    pub title: Option<String>,
    pub origin: Origin,
}

/// Where a key comes from.
#[derive(Clone, Copy, Serialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Origin {
    BranchName,
    /// The Tracker ties the branch to the Issue.
    Tracker,
    PrTitle {
        pr: u64,
    },
    PrBody {
        pr: u64,
    },
}

#[derive(Serialize)]
pub struct Unmatched {
    pub branch: String,
    /// The Issues its PR names, if it doesn't say which one it is for.
    pub several: Vec<Named>,
}

#[derive(Serialize)]
pub struct Named {
    pub key: String,
    pub title: Option<String>,
}

#[derive(Serialize)]
pub struct NotFound {
    pub branch: String,
    pub key: String,
    pub origin: Origin,
    pub error: Error,
}

/// Looks for the Issue of each Worktree of the Project that has no stored link.
pub fn find(config: &Config, project: Option<&str>) -> Result<Guesses, Error> {
    let store = Store::open()?;
    let (state, path, is_current) = project::choose(config, &store, project)?;
    let format = links::key_format(config, &path)?;
    let source = config.tracker(&path).expect("keys are of a Tracker");
    let records = &state.projects[&path];
    let listing = Wt::find()?.list(&path)?;
    let branches: Vec<String> = listing
        .branches()
        .filter(|branch| records.issue_key(branch).is_none())
        .map(str::to_owned)
        .collect();
    let mut search = Search {
        format,
        source,
        issues: Issues::new(source),
        left: branches.clone(),
        matches: Vec::new(),
        several: HashMap::new(),
        not_found: Vec::new(),
        errors: Vec::new(),
    };
    search.by_name();
    search.by_tracker();
    search.by_pr(config, &path);
    search.issues.disconnect();
    let Search {
        issues,
        left,
        mut matches,
        mut several,
        mut not_found,
        errors: other_errors,
        ..
    } = search;
    let place = |branch: &String| branches.iter().position(|other| other == branch);
    matches.sort_by_key(|found| place(&found.branch));
    not_found.sort_by_key(|missing| place(&missing.branch));
    let mut errors: Vec<Error> = Vec::new();
    for error in issues.errors.into_iter().chain(other_errors) {
        // One outage fails many lookups.
        if !errors.iter().any(|other| other.message == error.message) {
            errors.push(error);
        }
    }
    let unmatched = left.into_iter().map(|branch| Unmatched {
        several: several.remove(&branch).unwrap_or_default(),
        branch,
    });
    Ok(Guesses {
        project: project::name(config, &path).to_owned(),
        matches,
        unmatched: unmatched.collect(),
        not_found,
        errors,
        is_current,
        project_path: path,
    })
}

struct Search<'a> {
    format: KeyFormat<'a>,
    source: TrackerOf<'a>,
    issues: Issues<'a>,
    /// The branches without a match so far.
    left: Vec<String>,
    matches: Vec<Match>,
    /// By branch.
    several: HashMap<String, Vec<Named>>,
    not_found: Vec<NotFound>,
    errors: Vec<Error>,
}

/// Keys that are equally likely to be the right one.
struct Candidates {
    keys: Vec<String>,
    origin: Origin,
}

impl Search<'_> {
    /// The rule of `moira list`.
    fn by_name(&mut self) {
        let candidates = self.left.iter().filter_map(|branch| {
            let candidates = Candidates {
                keys: vec![self.format.guess(branch)?],
                origin: Origin::BranchName,
            };
            Some((branch.clone(), [candidates].into()))
        });
        let candidates = candidates.collect();
        self.choose(candidates);
    }

    fn by_tracker(&mut self) {
        for (branch, issue) in self.issues.find_by_branch(&self.left) {
            // Linear also finds those of other teams.
            if let Some(key) = self.format.parse(&issue.key) {
                self.add(branch, key, Some(issue.title), Origin::Tracker);
            }
        }
    }

    fn by_pr(&mut self, config: &Config, path: &str) {
        if self.left.is_empty() {
            return;
        }
        let Some(forge) = ForgeOf::find(config, path) else {
            return;
        };
        self.issues.disconnect();
        let (prs, errors) = read_prs(&forge, path, &self.left);
        self.errors.extend(errors);
        let candidates = prs
            .into_iter()
            .map(|found| {
                let candidates = self.candidates_of_pr(&forge, &found);
                (found.branch, candidates)
            })
            .collect();
        self.choose(candidates);
    }

    /// The keys in the title and then in the body, each time those first that the PR
    /// closes.
    fn candidates_of_pr(&self, forge: &ForgeOf, found: &Found) -> VecDeque<Candidates> {
        let Found { pr, body, .. } = found;
        // Only GitHub has numbers, whose scope is one repository. The PRs can be in
        // another one.
        let scope = self.source.scope.first();
        let scope = scope.and_then(|scope| Repository::parse(scope.as_str()));
        let is_ours = |place: Place| {
            let host = place.host.unwrap_or(forge.host);
            let is_scope =
                |repository: &Repository| scope.as_ref().is_some_and(|scope| scope.is(repository));
            host.eq_ignore_ascii_case(self.source.account.github_host())
                && match place.repository {
                    Some(name) => Repository::parse(name).is_some_and(|named| is_scope(&named)),
                    None => is_scope(&forge.repository),
                }
        };
        let number = pr.number;
        let texts = [
            (pr.title.clone(), Origin::PrTitle { pr: number }),
            (without_comments(body), Origin::PrBody { pr: number }),
        ];
        let texts = texts.map(|(text, origin)| (self.format.mentions(&text, is_ours), origin));
        let closed: Vec<String> = texts
            .iter()
            .flat_map(|(mentions, _)| mentions)
            .filter(|mention| mention.closes)
            .map(|mention| mention.key.clone())
            .collect();
        let mut candidates = VecDeque::new();
        for (mentions, origin) in texts {
            let keys = mentions.into_iter().map(|mention| mention.key);
            let (first, then): (Vec<_>, Vec<_>) = keys.partition(|key| closed.contains(key));
            let both = [first, then].into_iter().filter(|keys| !keys.is_empty());
            candidates.extend(both.map(|keys| Candidates { keys, origin }));
        }
        candidates
    }

    /// Goes through the candidates of each branch until the Tracker has some of them.
    /// If it has several, moira can't tell which one is right.
    fn choose(&mut self, mut branches: Vec<(String, VecDeque<Candidates>)>) {
        loop {
            branches.retain(|(_, candidates)| !candidates.is_empty());
            if branches.is_empty() {
                return;
            }
            let keys = branches
                .iter()
                .flat_map(|(_, candidates)| &candidates[0].keys);
            self.issues.read(keys.cloned().collect());
            for (branch, candidates) in &mut branches {
                let Some(Candidates { keys, origin }) = candidates.pop_front() else {
                    continue;
                };
                let mut found = Vec::new();
                for key in keys {
                    match self.issues.title(&key) {
                        Ok(title) => found.push(Named { key, title }),
                        Err(error) => self.not_found.push(NotFound {
                            branch: branch.clone(),
                            key,
                            origin,
                            error,
                        }),
                    }
                }
                if found.is_empty() {
                    continue;
                }
                candidates.clear();
                if found.len() > 1 {
                    self.several.insert(branch.clone(), found);
                } else if let Some(Named { key, title }) = found.pop() {
                    self.add(branch.clone(), key, title, origin);
                }
            }
        }
    }

    fn add(&mut self, branch: String, key: String, title: Option<String>, origin: Origin) {
        self.left.retain(|left| *left != branch);
        self.matches.push(Match {
            branch,
            key,
            title,
            origin,
        });
    }
}

/// The Issues of the Project's Tracker, as far as moira asked for them.
struct Issues<'a> {
    source: TrackerOf<'a>,
    /// Or why there is no use in asking. None until the first question.
    tracker: Option<Result<Box<dyn Tracker>, Error>>,
    /// By key.
    read: HashMap<String, Result<Issue, Error>>,
    /// Without those about Issues it doesn't have.
    errors: Vec<Error>,
}

impl<'a> Issues<'a> {
    fn new(source: TrackerOf<'a>) -> Self {
        Self {
            source,
            tracker: None,
            read: HashMap::new(),
            errors: Vec::new(),
        }
    }

    /// Connects the first time. None if there is no use in asking.
    fn connect(&mut self) -> Option<&dyn Tracker> {
        if self.tracker.is_none() {
            let tracker = tracker::connect_if_allowed(&self.source, Some(limit()));
            self.errors.extend(tracker.as_ref().err().cloned());
            self.tracker = Some(tracker);
        }
        let tracker = self.tracker.as_ref()?.as_ref().ok()?;
        Some(tracker.as_ref())
    }

    /// Keeps what the adapter wants to remember. The next question connects again, so
    /// that its time doesn't run while moira does something else.
    fn disconnect(&mut self) {
        if let Some(Ok(tracker)) = self.tracker.take_if(|tracker| tracker.is_ok()) {
            TrackerFile::of(&self.source).save_facts(tracker.facts());
        }
    }

    /// Reads the Issues with these keys, unless it did already.
    fn read(&mut self, mut keys: Vec<String>) {
        keys.sort_unstable();
        keys.dedup();
        keys.retain(|key| !self.read.contains_key(key));
        if keys.is_empty() {
            return;
        }
        let Some(tracker) = self.connect() else {
            return;
        };
        let issues = tracker.get_many(&keys);
        let down = tracker::failure_of_tracker(&issues).cloned();
        let errors = issues.iter().filter_map(|(_, issue)| issue.as_ref().err());
        let errors: Vec<Error> = errors
            .filter(|error| error.kind != Kind::NotFound)
            .cloned()
            .collect();
        self.failed(errors, down);
        self.read.extend(issues);
    }

    /// The title, or None if moira can't tell. It fails if the Tracker doesn't have
    /// the Issue.
    fn title(&self, key: &str) -> Result<Option<String>, Error> {
        match self.read.get(key) {
            Some(Ok(issue)) => Ok(Some(issue.title.clone())),
            Some(Err(error)) if error.kind == Kind::NotFound => Err(error.clone()),
            Some(Err(_)) | None => Ok(None),
        }
    }

    /// The Issues the Tracker itself ties to these branches.
    fn find_by_branch(&mut self, branches: &[String]) -> Vec<(String, Issue)> {
        if branches.is_empty() {
            return Vec::new();
        }
        let Some(tracker) = self.connect() else {
            return Vec::new();
        };
        let issues = tracker.find_by_branches(branches);
        let down = tracker::failure_of_tracker(&issues).cloned();
        let errors = issues.iter().filter_map(|(_, issue)| issue.as_ref().err());
        self.failed(errors.cloned().collect(), down);
        let issues = issues.into_iter();
        issues
            .filter_map(|(branch, issue)| Some((branch, issue.ok()??)))
            .collect()
    }

    /// Keeps what went wrong, and why there is no use in asking again, if so.
    fn failed(&mut self, errors: Vec<Error>, down: Option<Error>) {
        for error in &errors {
            let file = TrackerFile::of(&self.source);
            file.source_file().record_rate_limit(error);
        }
        self.errors.extend(errors);
        if let Some(error) = down {
            self.disconnect();
            self.tracker = Some(Err(error));
        }
    }
}

fn limit() -> Limit {
    Limit {
        until: Instant::now() + TIME,
        waits: false,
    }
}

/// The PR of a branch.
struct Found {
    branch: String,
    pr: PullRequest,
    /// Empty if it couldn't be read.
    body: String,
}

/// The PRs of these branches, and what went wrong.
fn read_prs(forge: &ForgeOf, path: &str, branches: &[String]) -> (Vec<Found>, Vec<Error>) {
    let file = ForgeFile::of(forge);
    let refusal = file.load().standing.refusal("GitHub", clock::now());
    let connect = || Github::connect(forge.host, forge.access, limit());
    let mut github = match refusal.map_or_else(connect, Err) {
        Ok(github) => github,
        Err(error) => return (Vec::new(), vec![error]),
    };
    let heads = forge.heads(path, branches.to_vec());
    let lookups = github.pull_requests(&forge.repository, &heads);
    let mut errors = Vec::new();
    let mut prs = Vec::new();
    for (branch, lookup) in branches.iter().zip(lookups) {
        match lookup {
            Ok(pr) => prs.extend(pr.map(|pr| (branch.clone(), pr))),
            Err(error) => errors.push(error),
        }
    }
    let numbers: Vec<u64> = prs.iter().map(|(_, pr)| pr.number).collect();
    // Without the bodies there are still the titles.
    let (bodies, error) = github.bodies(&forge.repository, &numbers);
    errors.extend(error);
    for error in &errors {
        file.source_file().record_rate_limit(error);
    }
    let prs = prs.into_iter().map(|(branch, pr)| Found {
        body: bodies.get(&pr.number).cloned().unwrap_or_default(),
        branch,
        pr,
    });
    (prs.collect(), errors)
}

/// The text without HTML comments, where a template can say `Closes ENG-123`.
fn without_comments(text: &str) -> String {
    let mut parts = text.split("<!--");
    let mut kept = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        // One that never ends hides the rest.
        kept.push_str(part.split_once("-->").map_or("", |(_, rest)| rest));
    }
    kept
}

//! `moira list`: what is known about every Project, with its Worktrees and my Issues.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde::Serialize;

use crate::cache::forge::{FetchedPrs, ForgeFile, ForgeSource};
use crate::cache::standing::{Due, Standing};
use crate::cache::{LastRefresh, SourceId, TrackerFile, TrackerSource};
use crate::clock::{self, Time};
use crate::config::{Config, StateKind, Text, TrackerOf};
use crate::error::Error;
use crate::forge::{self, ForgeKind, ForgeOf, PullRequest};
use crate::links::{self, Link};
use crate::mismatch::{self, KnownPr};
use crate::parallel;
use crate::project;
use crate::reconcile::{self, Stale};
use crate::state::{self, State, Store};
use crate::tracker::{self, Extra};
use crate::worktrees::{self, Worktrees};
use crate::wt::{self, GitState, Unmanaged, Wt};
use crate::zoxide;

#[derive(Serialize)]
pub struct Listed {
    pub projects: Vec<Row>,
    /// The network sources of these Projects.
    pub sources: Vec<SourceRow>,
    /// Whether an automatic refresh should fetch from any of them now.
    pub refresh_due: bool,
    /// Folders the user goes to that could become Projects, the most used first.
    /// Empty if only one Project was asked for, or only what is in the cache.
    pub folders: Vec<Folder>,
    pub dashboard: Dashboard,
}

/// What the config says about the dashboard, which the Rex plugin draws.
#[derive(Serialize)]
pub struct Dashboard {
    /// Whether it starts with only the Issues of the current cycle.
    pub current_cycle: bool,
    /// The accounts the listed Projects use, in the order to go through them.
    pub accounts: Vec<String>,
}

/// The main worktree of a repo that isn't a Project yet.
#[derive(Serialize)]
pub struct Folder {
    /// The name it would have as a Project.
    pub name: String,
    pub path: String,
}

/// What the cache has of a network source.
#[derive(Serialize)]
pub struct SourceRow {
    #[serde(flatten)]
    pub source: SourceId,
    /// Seconds since it was fetched for the Project where that is the longest
    /// ago. None if it never was for any of them.
    pub age: Option<u64>,
    /// The names of the Projects it was never fetched for.
    pub never_fetched: Vec<String>,
    /// What failed in the last refresh, for any of them.
    pub error: Option<Error>,
    /// Whether an automatic refresh should fetch from it now.
    #[serde(skip)]
    pub is_due: bool,
    /// For how many seconds automatic refreshes leave it alone, because little
    /// is left of its hourly budget.
    #[serde(skip)]
    pub low_budget_left: Option<u64>,
}

impl SourceRow {
    /// What the user should know about it.
    pub fn warnings(&self) -> Vec<String> {
        let low_budget = self.low_budget_left.map(|seconds| {
            let minutes = seconds.div_ceil(60);
            format!(
                "little is left of its hourly budget, so for {minutes} min only moira refresh \
                 fetches from it"
            )
        });
        let error = self.error.as_ref().map(|error| error.message.clone());
        low_budget.into_iter().chain(error).collect()
    }
}

#[derive(Serialize)]
pub struct Worktree {
    pub branch: String,
    pub path: String,
    /// From the stored Issue Link, or else guessed.
    pub issue: Option<Issue>,
    /// The PR of its branch, as last fetched. Only `pr_lookup` tells whether
    /// None means that there is no PR.
    pub pr: Option<PullRequest>,
    pub pr_lookup: PrLookup,
    /// What disagrees about whether its work is over, in words for the user.
    pub mismatch: Option<String>,
    /// The Rex window IDs of its Tabs as recorded, the oldest first. Some can be
    /// closed by now.
    pub tabs: Vec<String>,
}

/// What disagrees about whether the work of a Worktree is over. Only a stored link counts.
fn find_mismatch(
    issue: Option<&Issue>,
    pr: Option<&PullRequest>,
    lookup: &PrLookup,
    git: &GitState,
) -> Option<String> {
    let issue = issue.filter(|issue| !issue.guess)?;
    let kind = issue.details.as_ref()?.kind;
    let pr = match (pr, lookup) {
        (Some(pr), _) => KnownPr::Is(pr.state),
        (None, PrLookup::Done | PrLookup::NoForge) => KnownPr::Missing,
        (None, PrLookup::Never | PrLookup::Failed { .. }) => KnownPr::Unknown,
    };
    let found = mismatch::find(kind, pr, git.has_unmerged_commits)?;
    Some(found.to_string())
}

/// What came of looking for the PR of a Worktree.
#[derive(Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PrLookup {
    /// The Project has no Forge moira knows.
    NoForge,
    /// No refresh asked for it yet.
    Never,
    /// The last refresh knows whether there is a PR.
    Done,
    /// The last refresh couldn't tell, so a PR is from an earlier one.
    Failed { error: Error },
}

#[derive(Serialize)]
pub struct Issue {
    pub key: String,
    /// It only comes from the branch's name.
    pub guess: bool,
    /// Another Worktree of the Project has the same Issue.
    pub shared: bool,
    /// Missing until a refresh found it.
    #[serde(flatten)]
    pub details: Option<Details>,
    /// Why the last refresh didn't find it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
}

/// An Issue of a Project's own list.
#[derive(Serialize)]
pub struct ListedIssue {
    pub key: String,
    /// Its state is one in which it waits for others, as the config says.
    pub is_waiting: bool,
    #[serde(flatten)]
    pub details: Details,
}

/// What the Tracker says about an Issue, with its place among the State categories.
#[derive(Serialize)]
pub struct Details {
    pub title: String,
    pub url: String,
    /// The Tracker's own name of its state.
    pub state: String,
    pub category: String,
    pub kind: StateKind,
    /// Whether it is in the current cycle of its team or project. None if that has no
    /// current cycle, as far as moira knows.
    pub is_in_current_cycle: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Details {
    fn of(config: &Config, path: &str, issue: &tracker::Issue) -> Self {
        let category = config.state_category(path, &issue.state, issue.native_kind);
        Self {
            title: issue.title.clone(),
            url: issue.url.clone(),
            state: issue.state.clone(),
            category: category.name.as_str().to_owned(),
            kind: category.kind,
            is_in_current_cycle: issue.is_in_current_cycle,
            extra: issue.extra.clone(),
        }
    }

    /// Whether the State category says no more than the Tracker's own name.
    pub fn is_state_named_like_category(&self) -> bool {
        self.state.to_lowercase() == self.category.to_lowercase()
    }
}

#[derive(Serialize)]
pub struct Row {
    pub name: String,
    pub path: String,
    /// Its path is gone.
    pub missing: bool,
    /// The listing is from the cache, because `wt` failed or wasn't asked.
    pub old: bool,
    /// Why `wt` failed.
    pub error: Option<Error>,
    /// The Project's session as recorded. It can be gone by now.
    pub session_id: Option<String>,
    /// The branch of the main worktree.
    pub branch: Option<String>,
    pub worktrees: Vec<Worktree>,
    pub unmanaged: Vec<Unmanaged>,
    /// The name of the account of its Tracker, if it has one.
    pub account: Option<String>,
    /// My Issues that aren't done, cancelled or in a hidden state, with a Worktree or not.
    pub issues: Vec<ListedIssue>,
}

/// What is known about Projects without asking a network source.
struct Known {
    projects: Vec<Row>,
    sources: Vec<SourceRow>,
    /// The records to forget.
    stale: Vec<Stale>,
}

/// The Trackers' part of the cache, by the name of the account.
type TrackerSources<'a> = BTreeMap<&'a Text, TrackerSource>;

/// The Projects' Forges, with their part of the cache by host.
struct Forges<'a> {
    projects: Vec<(&'a str, ForgeOf<'a>)>,
    sources: BTreeMap<&'a str, (ForgeKind, ForgeSource)>,
}

impl<'a> Forges<'a> {
    fn load(config: &'a Config, paths: &[&'a str]) -> Self {
        let projects = forge::of_projects(config, paths);
        let mut sources = BTreeMap::new();
        for (_, forge) in &projects {
            let load = || (forge.kind, ForgeFile::of(forge).load());
            sources.entry(forge.host).or_insert_with(load);
        }
        Self { projects, sources }
    }

    /// What is known about the PRs of the Project at this path.
    fn prs(&self, path: &str) -> Prs<'_> {
        let mut projects = self.projects.iter();
        let Some((_, forge)) = projects.find(|(project, _)| *project == path) else {
            return Prs::NoForge;
        };
        let (_, source) = &self.sources[forge.host];
        source.project(path, forge).map_or(Prs::Never, Prs::Fetched)
    }
}

/// What is known about the PRs of one Project.
enum Prs<'a> {
    NoForge,
    /// No refresh asked for them yet.
    Never,
    Fetched(&'a FetchedPrs),
}

impl Prs<'_> {
    /// The PR of a branch, and what came of looking for it.
    fn look_up(&self, branch: &str) -> (Option<PullRequest>, PrLookup) {
        let lookup = match self {
            Self::NoForge => return (None, PrLookup::NoForge),
            Self::Never => None,
            Self::Fetched(fetched) => fetched.lookup(branch),
        };
        let Some(lookup) = lookup else {
            return (None, PrLookup::Never);
        };
        let outcome = match &lookup.error {
            Some(error) => PrLookup::Failed {
                error: error.clone(),
            },
            None => PrLookup::Done,
        };
        (lookup.pr.clone(), outcome)
    }
}

/// What the cache has for one Project.
struct Cached<'a> {
    scope: &'a [Text],
    /// None if its Issues were never fetched. The source can have other
    /// Projects' then.
    issues: Option<&'a TrackerSource>,
    prs: Prs<'a>,
}

impl<'a> Cached<'a> {
    fn issue(&self, key: &str) -> Option<&'a Result<tracker::Issue, Error>> {
        self.issues?.issue(self.scope, key)
    }
}

/// Registers the Projects of the config and the one moira runs in. Then lists the
/// Project asked for, by name or path, or all of them with the folders that could become
/// one, and forgets the Projects' stale records.
pub fn list(config: &Config, project: Option<&str>) -> Result<Listed, Error> {
    let store = Store::open()?;
    let (state, _) = project::register(config, &store)?;
    let paths = project::select(config, &state, project)?;
    let due = config.refresh.max_age().map(|max_age| Due {
        max_age,
        started: None,
    });
    let wt = Wt::find();
    let (known, folders) = parallel::both(
        || read(config, &state, &paths, Some(&wt), due),
        || match project {
            Some(_) => Vec::new(),
            None => new_folders(config, &state),
        },
    );
    let Known {
        projects,
        sources,
        stale,
    } = known;
    if let Err(error) = reconcile::forget(&store, &stale) {
        eprintln!("warning: can't drop old records: {}", error.message);
    }
    Ok(listed(config, projects, sources, folders))
}

/// Lists the same from the cache alone, without `wt` or the folders, for whoever can't
/// wait for them. It changes nothing.
pub fn list_cached(config: &Config, project: Option<&str>) -> Result<Listed, Error> {
    let store = Store::open()?;
    let state = project::load_quietly(config, &store)?;
    let paths = project::select(config, &state, project)?;
    let known = read(config, &state, &paths, None, None);
    Ok(listed(config, known.projects, known.sources, Vec::new()))
}

fn listed(
    config: &Config,
    projects: Vec<Row>,
    sources: Vec<SourceRow>,
    folders: Vec<Folder>,
) -> Listed {
    Listed {
        dashboard: Dashboard {
            current_cycle: config.dashboard.current_cycle,
            accounts: config.order_accounts(
                projects
                    .iter()
                    .filter_map(|project| project.account.as_deref()),
            ),
        },
        refresh_due: sources.iter().any(|source| source.is_due),
        projects,
        sources,
        folders,
    }
}

/// Reads what is known about the Projects at these paths, which are in the state. That
/// must be from before the call, or a new Worktree looks gone. Without `wt`, the Worktrees
/// are those last seen. `due` is None if there are no automatic refreshes.
fn read(
    config: &Config,
    state: &State,
    paths: &[&str],
    wt: Option<&Result<Wt, Error>>,
    due: Option<Due>,
) -> Known {
    let trackers = tracker::of_projects(config, paths);
    let mut sources = TrackerSources::new();
    for (_, tracker) in &trackers {
        let load = || TrackerFile::of(tracker).load();
        sources.entry(tracker.name).or_insert_with(load);
    }
    let forges = Forges::load(config, paths);
    let rows = parallel::map(paths, |path| {
        let records = &state.projects[*path];
        row(config, wt, &sources, &forges, path, records)
    });
    let (mut projects, stale): (Vec<Row>, Vec<Vec<Stale>>) = rows.into_iter().unzip();
    projects.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    Known {
        projects,
        sources: tracker_rows(config, &trackers, &sources, due)
            .chain(forge_rows(config, &forges, due))
            .collect(),
        stale: stale.into_iter().flatten().collect(),
    }
}

fn new_folders(config: &Config, state: &State) -> Vec<Folder> {
    let mut seen = HashSet::new();
    let mut repos = zoxide::folders();
    // Spares most folders a thread and the calls of git.
    repos.retain(|folder| {
        !state.projects.contains_key(folder) && project::exists(Path::new(folder))
    });
    parallel::map(&repos, |repo| project::as_main_worktree(Path::new(repo)))
        .into_iter()
        .flatten()
        // zoxide can know a folder by several paths.
        .filter(|path| !state.projects.contains_key(path) && seen.insert(path.clone()))
        .map(|path| Folder {
            name: project::name(config, &path).to_owned(),
            path,
        })
        .collect()
}

fn tracker_rows<'a>(
    config: &'a Config,
    trackers: &'a [(&str, TrackerOf)],
    sources: &'a TrackerSources,
    due: Option<Due>,
) -> impl Iterator<Item = SourceRow> + 'a {
    sources.iter().map(move |(name, source)| {
        let trackers = trackers.iter().filter(|(_, tracker)| tracker.name == *name);
        let fetched = trackers.map(|(path, tracker)| {
            let fetched = source.project(path, tracker.scope);
            (*path, fetched.map(|fetched| &fetched.last))
        });
        let id = SourceId::tracker(name, config.accounts[*name].kind());
        source_row(config, id, &source.standing, fetched, due)
    })
}

fn forge_rows<'a>(
    config: &'a Config,
    forges: &'a Forges,
    due: Option<Due>,
) -> impl Iterator<Item = SourceRow> + 'a {
    forges.sources.iter().map(move |(host, (kind, source))| {
        let projects = forges.projects.iter();
        let projects = projects.filter(|(_, forge)| forge.host == *host);
        let fetched = projects.map(|(path, forge)| {
            let fetched = source.project(path, forge);
            (*path, fetched.map(|fetched| &fetched.last))
        });
        let id = SourceId::forge(host, *kind);
        source_row(config, id, &source.standing, fetched, due)
    })
}

/// Sums up a source from the last refresh of each of its Projects.
fn source_row<'a>(
    config: &Config,
    source: SourceId,
    standing: &Standing,
    projects: impl Iterator<Item = (&'a str, Option<&'a LastRefresh>)>,
    due: Option<Due>,
) -> SourceRow {
    let now = clock::now();
    let mut is_due = false;
    let mut oldest: Option<Time> = None;
    let mut never_fetched = Vec::new();
    let mut errors = Vec::new();
    for (path, last) in projects {
        is_due |= due.is_some_and(|due| standing.is_due(last, due, now));
        match last.and_then(|last| last.at) {
            Some(at) => oldest = Some(oldest.map_or(at, |oldest| oldest.min(at))),
            None => never_fetched.push(project::name(config, path).to_owned()),
        }
        errors.extend(last.and_then(|last| last.error.clone()));
    }
    SourceRow {
        source,
        age: oldest.map(|at| now.saturating_sub(at) / 1000),
        never_fetched,
        error: Error::join(errors),
        is_due,
        low_budget_left: due
            .and_then(|_| standing.low_budget_left(now))
            .map(|left| left.div_ceil(1000)),
    }
}

/// A broken `wt` is each Project's error, so that the cache still helps.
fn row(
    config: &Config,
    wt: Option<&Result<Wt, Error>>,
    sources: &TrackerSources,
    forges: &Forges,
    path: &str,
    records: &state::Project,
) -> (Row, Vec<Stale>) {
    let Worktrees {
        listing,
        missing,
        old,
        failure,
    } = wt.map_or_else(
        || worktrees::read_cached(path),
        |wt| worktrees::read(wt, path),
    );
    let stale = match wt {
        Some(Ok(wt)) if !missing && failure.is_none() => {
            reconcile::find_stale(wt, path, records, &listing)
        }
        _ => Vec::new(),
    };
    let tracker = config.tracker(path);
    let source = tracker.and_then(|tracker| sources.get(tracker.name));
    let fetched = tracker.and_then(|tracker| source?.project(path, tracker.scope));
    let cached = Cached {
        scope: tracker.map_or(&[][..], |tracker| tracker.scope),
        issues: source.filter(|_| fetched.is_some()),
        prs: forges.prs(path),
    };
    let issues = |keys: &[String]| -> Vec<ListedIssue> {
        keys.iter()
            .filter_map(|key| cached.issue(key)?.as_ref().ok())
            .filter(|issue| !config.is_done_or_cancelled(path, issue))
            .filter(|issue| !config.is_hidden(path, &issue.state))
            .map(|issue| ListedIssue {
                key: issue.key.clone(),
                is_waiting: config.is_waiting(path, &issue.state),
                details: Details::of(config, path, issue),
            })
            .collect()
    };
    let row = Row {
        name: project::name(config, path).to_owned(),
        path: path.to_owned(),
        missing,
        old,
        error: failure,
        session_id: records.session_id.clone(),
        branch: listing.branch,
        worktrees: with_details(config, &cached, path, records, listing.worktrees),
        unmanaged: listing.unmanaged,
        account: tracker.map(|tracker| tracker.name.as_str().to_owned()),
        issues: fetched.map_or_else(Vec::new, |fetched| issues(&fetched.mine)),
    };
    (row, stale)
}

/// Adds the Issue and the PR of each Worktree of the Project at this path.
fn with_details(
    config: &Config,
    cached: &Cached,
    path: &str,
    records: &state::Project,
    worktrees: Vec<wt::Worktree>,
) -> Vec<Worktree> {
    let mut worktrees: Vec<Worktree> = worktrees
        .into_iter()
        .map(
            |wt::Worktree {
                 branch,
                 path: folder,
                 git,
             }| {
                let link = links::of(config, path, records, &branch);
                let issue = link.map(|Link { key, guess }| {
                    let found = cached.issue(&key);
                    let issue = found.and_then(|found| found.as_ref().ok());
                    Issue {
                        guess,
                        shared: false,
                        details: issue.map(|issue| Details::of(config, path, issue)),
                        error: found.and_then(|found| found.as_ref().err().cloned()),
                        key,
                    }
                });
                let (pr, pr_lookup) = cached.prs.look_up(&branch);
                let mismatch = find_mismatch(issue.as_ref(), pr.as_ref(), &pr_lookup, &git);
                Worktree {
                    tabs: records.tabs(&branch).to_vec(),
                    branch,
                    path: folder,
                    issue,
                    pr,
                    pr_lookup,
                    mismatch,
                }
            },
        )
        .collect();
    let mut uses: HashMap<String, u32> = HashMap::new();
    for issue in worktrees.iter().filter_map(|row| row.issue.as_ref()) {
        *uses.entry(issue.key.clone()).or_default() += 1;
    }
    for issue in worktrees.iter_mut().filter_map(|row| row.issue.as_mut()) {
        issue.shared = uses[&issue.key] > 1;
    }
    worktrees
}

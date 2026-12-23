//! `moira refresh`: fetching from the network sources into the cache.

pub mod detached;
mod prs;
mod turn;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::thread;

use serde::Serialize;

pub use crate::cache::standing::Due;
use crate::cache::standing::Outcome;
use crate::cache::{Fetched, Found, LastRefresh, Refresh, SourceId, TrackerFile, TrackerSource};
use crate::clock;
use crate::config::{Config, Text, TrackerOf};
use crate::error::{Error, Kind};
use crate::forge::{self, ForgeOf};
use crate::links;
use crate::parallel;
use crate::project;
pub use crate::refresh::turn::{ByDaemon, Trigger};
use crate::refresh::turn::{LeftOut, Turn};
use crate::state::{self, State, Store};
use crate::tracker::{self, Tracker};
use crate::worktrees::{self, Worktrees};
use crate::wt::Wt;

/// How the refresh of one source went.
#[derive(Serialize)]
pub struct Refreshed {
    #[serde(flatten)]
    pub source: SourceId,
    /// What failed, for any of its Projects. The others can be fine.
    pub error: Option<Error>,
    /// The Issues that weren't found.
    pub warnings: Vec<String>,
    /// The daemon left it out, because it found no token. For others that is only an
    /// error.
    #[serde(skip)]
    pub lacks_token: bool,
}

impl Refreshed {
    /// The daemon left this source out, for this reason.
    fn without_token(source: SourceId, error: Error) -> Self {
        Self {
            source,
            error: Some(error),
            warnings: Vec::new(),
            lacks_token: true,
        }
    }
}

/// What to fetch for one Project.
struct Wanted<'a> {
    path: &'a str,
    tracker: TrackerOf<'a>,
    /// The Issues of its Worktrees.
    keys: Vec<String>,
}

/// What to refresh, for whom.
pub struct Job<'a> {
    pub config: &'a Config,
    /// The paths of the Projects.
    pub projects: &'a [&'a str],
    pub target: Target,
    pub trigger: Trigger<'a>,
    /// Reads the state again, once a source's turn has come.
    pub read_state: &'a (dyn Fn() -> Result<State, Error> + Sync),
    pub on_progress: &'a (dyn Fn(Progress) + Sync),
}

/// What a refresh fetches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// My Issues, those of the Worktrees, and the PRs.
    Usual,
    Prs,
    /// Everybody's Issues, which the usual refresh leaves out.
    EveryIssue,
}

impl Target {
    /// How the last refresh of these went, for a Project's Tracker.
    fn last(self, fetched: &Fetched) -> &LastRefresh {
        match self {
            Self::Usual | Self::Prs => &fetched.last,
            Self::EveryIssue => &fetched.every_issue.last,
        }
    }

    /// Fetches these from a Project's Tracker.
    fn fetch(
        self,
        config: &Config,
        tracker: &dyn Tracker,
        wanted: &Wanted,
    ) -> Result<Found, Error> {
        match self {
            Self::Usual | Self::Prs => fetch(config, tracker, wanted),
            Self::EveryIssue => fetch_every(config, tracker, wanted),
        }
    }
}

/// What a refresh is at, with the path of a Project. Each of its sources says both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress<'a> {
    /// The Project is among those whose turn it is with a source.
    Began(&'a str),
    /// What the source said about it is in the cache, or nothing came of it.
    Ended(&'a str),
}

/// Says that a Project is being fetched, until it is dropped.
struct Fetching<'a> {
    project: &'a str,
    on_progress: &'a (dyn Fn(Progress) + Sync),
}

impl Drop for Fetching<'_> {
    fn drop(&mut self) {
        (self.on_progress)(Progress::Ended(self.project));
    }
}

/// What the refreshes of all sources share.
struct Context<'a> {
    job: &'a Job<'a>,
    /// Found only once a source is due.
    wt: LazyLock<Result<Wt, Error>>,
    /// The Projects whose `wt` failure was reported already.
    warned: Mutex<BTreeSet<String>>,
}

impl Context<'_> {
    /// Says that this Project is being fetched, for as long as the result lives.
    fn fetching<'s>(&'s self, project: &'s str) -> Fetching<'s> {
        (self.job.on_progress)(Progress::Began(project));
        Fetching {
            project,
            on_progress: self.job.on_progress,
        }
    }

    /// Lists the Worktrees of the Project at this path, and warns once if `wt`
    /// failed.
    fn worktrees(&self, path: &str) -> Worktrees {
        let read = worktrees::read(&self.wt, path);
        if let Some(error) = &read.failure {
            let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
            if warned.insert(path.to_owned()) {
                let name = project::name(self.job.config, path);
                eprintln!("warning: {name}: {}", error.message);
            }
        }
        read
    }
}

/// Fetches from the sources of the Project asked for, or of all of them. It never
/// writes the state. An automatic refresh, also one of the daemon, leaves out the
/// sources it had nothing to do for.
pub fn refresh(
    config: &Config,
    project: Option<&str>,
    trigger: Trigger,
) -> Result<Vec<Refreshed>, Error> {
    let store = Store::open()?;
    let read_state = || project::load_quietly(config, &store);
    let state = match trigger {
        Trigger::Typed { .. } => project::load(config, &store)?,
        Trigger::Automatic { .. } => read_state()?,
    };
    run(&Job {
        config,
        projects: &project::select(config, &state, project)?,
        target: Target::Usual,
        trigger,
        read_state: &read_state,
        on_progress: &|_| {},
    })
}

/// The same for whoever shows what it is at.
pub fn run(job: &Job) -> Result<Vec<Refreshed>, Error> {
    let config = job.config;
    let mut sources: BTreeMap<&Text, Vec<(&str, TrackerOf)>> = BTreeMap::new();
    if job.target != Target::Prs {
        for (path, tracker) in tracker::of_projects(config, job.projects) {
            sources
                .entry(tracker.name)
                .or_default()
                .push((path, tracker));
        }
    }
    let mut forges: BTreeMap<&str, Vec<(&str, ForgeOf)>> = BTreeMap::new();
    if job.target != Target::EveryIssue {
        for (path, forge) in forge::of_projects(config, job.projects) {
            forges.entry(forge.host).or_default().push((path, forge));
        }
    }
    if sources.is_empty() && forges.is_empty() {
        return Ok(Vec::new());
    }
    let context = &Context {
        job,
        wt: LazyLock::new(Wt::find),
        warned: Mutex::default(),
    };
    thread::scope(|scope| {
        let trackers = sources
            .values()
            .map(|projects| scope.spawn(move || refresh_tracker(context, projects)));
        let forges = forges
            .values()
            .map(|projects| scope.spawn(move || Ok(prs::refresh(context, projects))));
        let threads: Vec<_> = trackers.chain(forges).collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("refreshing a source doesn't panic"))
            .filter_map(Result::transpose)
            .collect()
    })
}

/// Reads which Issues the Worktrees of these Projects are for.
fn read_wanted<'a>(
    context: &Context,
    projects: &[(&'a str, TrackerOf<'a>)],
) -> Result<Vec<Wanted<'a>>, Error> {
    let state = (context.job.read_state)()?;
    let known: Vec<_> = projects
        .iter()
        .filter_map(|(path, tracker)| Some((*path, *tracker, state.projects.get(*path)?)))
        .collect();
    Ok(parallel::map(&known, |&(path, tracker, records)| Wanted {
        path,
        tracker,
        keys: match context.job.target {
            Target::EveryIssue => Vec::new(),
            Target::Usual | Target::Prs => worktree_issues(context, path, records),
        },
    }))
}

/// The keys of the Issues of a Project's Worktrees, stored or guessed.
fn worktree_issues(context: &Context, path: &str, records: &state::Project) -> Vec<String> {
    let config = context.job.config;
    let format = config.key_format(path);
    let mut keys: Vec<String> = context
        .worktrees(path)
        .listing
        .worktrees
        .iter()
        .filter_map(|worktree| links::of(config, path, records, &worktree.branch))
        // A link can be older than the Project's Tracker.
        .filter_map(|link| format?.parse(&link.key))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Refreshes one Tracker account for these Projects, which all have it, one after the
/// other. Each is saved as it arrives. None if there is nothing to do.
fn refresh_tracker(
    context: &Context,
    projects: &[(&str, TrackerOf)],
) -> Result<Option<Refreshed>, Error> {
    let source = projects[0].1;
    let id = SourceId::tracker(source.name, source.account.kind());
    let report = |error, warnings| Refreshed {
        source: id.clone(),
        error,
        warnings,
        lacks_token: false,
    };
    let file = TrackerFile::of(&source);
    let target = context.job.target;
    let choose = |cached: &TrackerSource| {
        let mut chosen = projects.to_vec();
        let standing = &cached.standing;
        context
            .job
            .trigger
            .choose(standing, &mut chosen, |(path, tracker)| {
                Some(target.last(cached.project(path, tracker.scope)?))
            });
        chosen
    };
    let is_due = || !choose(&file.load()).is_empty();
    let token = || source.account.token();
    match context.job.trigger.leaves_out(&id, is_due, token) {
        Some(LeftOut::NothingToDo) => return Ok(None),
        Some(LeftOut::NoToken(error)) => return Ok(Some(Refreshed::without_token(id, error))),
        None => {}
    }
    let turn = match Turn::take(context.job.trigger, file.source_file(), id.kind) {
        Ok(Some(turn)) => turn,
        Ok(None) => return Ok(None),
        Err(error) => return Ok(Some(report(Some(error), Vec::new()))),
    };
    let cached = file.load();
    let projects = choose(&cached);
    if projects.is_empty() {
        return Ok(None);
    }
    let mut fetching: BTreeMap<&str, Fetching> = projects
        .iter()
        .map(|(path, _)| (*path, context.fetching(path)))
        .collect();
    // Only now, so that a refresh that waited for another one knows and fetches
    // nothing older than that one did.
    let wanted = read_wanted(context, &projects)?;
    // What the Tracker answered, once it was asked.
    let mut outcome: Option<Outcome> = None;
    let mut has_answered = false;
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    // Why there is no use in asking for the next Project.
    let mut down: Option<Error> = None;
    for wanted in &wanted {
        // Until the end of this turn, however it ends.
        let _fetching = fetching.remove(wanted.path);
        let scope = wanted.tracker.scope;
        let fetched = cached.project(wanted.path, scope);
        if turn.was_done(fetched.map(|fetched| target.last(fetched)))
            && cached.has_asked_for(wanted.path, scope, &wanted.keys)
        {
            let issues = wanted
                .keys
                .iter()
                .filter_map(|key| cached.issue(scope, key));
            warnings.extend(issues.filter_map(warning));
            continue;
        }
        if let Some(error) = &turn.refusal {
            errors.push(error.clone());
            continue;
        }
        let began = clock::now();
        let connect = || tracker::connect(&wanted.tracker, file.load().facts, Some(turn.limit));
        let tracker = down.clone().map_or_else(connect, Err);
        let (result, facts) = match &tracker {
            Ok(tracker) => {
                let result = target.fetch(context.job.config, tracker.as_ref(), wanted);
                (result, Some(tracker.facts()))
            }
            Err(error) => (Err(error.clone()), None),
        };
        has_answered |= result.is_ok();
        let failure = failure_of_source(&result);
        // After an outage among the other Issues, the next Project's can still come.
        let is_down = |error: &&Error| result.is_err() || error.is_of_account();
        down = failure.filter(is_down).cloned();
        if let Ok(tracker) = &tracker {
            let failure = failure.filter(|error| turn.is_trouble(error, has_answered));
            let before = outcome.and_then(|outcome| outcome.budget);
            outcome = Some(Outcome {
                failure: failure.cloned(),
                has_answered,
                budget: tracker.budget().or(before),
            });
        }
        match &result {
            Ok(found) => {
                warnings.extend(found.others.iter().filter_map(|(_, issue)| warning(issue)));
                errors.extend(found.failure());
            }
            Err(error) => errors.push(error.clone()),
        }
        let refresh = Refresh {
            project: wanted.path,
            scope,
            began,
            result,
        };
        match target {
            Target::Usual | Target::Prs => file.save(refresh, facts),
            Target::EveryIssue => file.save_every(refresh, facts),
        }
    }
    warnings.sort_unstable();
    warnings.dedup();
    turn.end(outcome.as_ref());
    Ok(Some(report(Error::join(errors), warnings)))
}

/// Why the Tracker itself failed, and not only what moira asked it for.
fn failure_of_source(result: &Result<Found, Error>) -> Option<&Error> {
    match result {
        Ok(found) => found.failure_of_account().or_else(|| found.outage()),
        Err(error) => Some(error).filter(|error| error.is_of_source()),
    }
}

/// What to say about an Issue the Tracker doesn't have.
fn warning(issue: &Result<tracker::Issue, Error>) -> Option<String> {
    let error = issue.as_ref().err()?;
    (error.kind == Kind::NotFound).then(|| error.message.clone())
}

/// Fetches my Issues that aren't done or cancelled and those of the Worktrees.
/// It fails only without mine.
fn fetch(config: &Config, tracker: &dyn Tracker, wanted: &Wanted) -> Result<Found, Error> {
    let mut mine = tracker.list_mine()?;
    mine.retain(|issue| {
        wanted.keys.contains(&issue.key) || !config.is_done_or_cancelled(wanted.path, issue)
    });
    let is_mine = |key: &String| mine.iter().any(|issue| issue.key == *key);
    let mut keys = wanted.keys.clone();
    keys.retain(|key| !is_mine(key));
    let others = tracker.get_many(&keys).each;
    Ok(Found {
        issues: mine,
        others,
    })
}

/// Fetches everybody's Issues that aren't done or cancelled.
fn fetch_every(config: &Config, tracker: &dyn Tracker, wanted: &Wanted) -> Result<Found, Error> {
    let mut issues = tracker.list_all()?;
    issues.retain(|issue| !config.is_done_or_cancelled(wanted.path, issue));
    let others = Vec::new();
    Ok(Found { issues, others })
}

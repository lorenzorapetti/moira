//! `moira cleanup`: which Worktrees are finished, and what would happen to them.

mod rules;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::Serialize;

use crate::cache::TrackerFile;
use crate::cache::forge::ForgeFile;
pub use crate::cleanup::rules::{BranchOutcome, Reason};
use crate::cleanup::rules::{Decision, Facts, Here, LinkedIssue, Pr};
use crate::clock::{self, Time};
use crate::config::Config;
use crate::error::{Error, Kind};
use crate::forge::{ForgeOf, PullRequest};
use crate::mismatch::{self, KnownPr};
use crate::parallel;
use crate::project;
use crate::refresh::{self, FoundWt, Trigger};
use crate::rex::{self, Unavailable};
use crate::state::{self, State, Store};
use crate::wt::{Checkout, Integration, Wt};

pub struct Request<'a> {
    /// Without any, it is about the Cleanup candidates.
    pub branches: &'a [String],
    pub scope: Scope<'a>,
}

/// The Projects to look at.
pub enum Scope<'a> {
    /// The one moira runs in.
    Current,
    /// By name or path.
    Project(&'a str),
    All,
}

#[derive(Serialize)]
pub struct Plan {
    pub worktrees: Vec<Planned>,
    /// The Projects moira couldn't look at.
    pub errors: Vec<ProjectError>,
    /// Whether a Worktree the user named is kept.
    #[serde(skip)]
    pub keeps_named: bool,
}

#[derive(Serialize)]
pub struct ProjectError {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub error: Error,
}

/// What would happen to a Worktree.
#[derive(Serialize)]
pub struct Planned {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
    pub outcome: Outcome,
    pub reason: Reason,
    /// None if the Worktree is kept, or only `wt` can tell once it removes it.
    pub branch_outcome: Option<BranchOutcome>,
    /// The ID of its last commit.
    pub head: Option<String>,
    /// The Rex window IDs of its Tabs as recorded.
    pub tabs: Vec<String>,
    /// What disagrees about whether its work is over, in words for the user.
    pub mismatches: Vec<String>,
    /// What moira couldn't do for the whole Project, in words for the user.
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    WouldRemove,
    Kept,
}

/// Fetches everything and decides about each Worktree. It removes nothing.
pub fn plan(config: &Config, request: &Request) -> Result<Plan, Error> {
    let store = Store::open()?;
    let (state, paths) = choose(config, &store, &request.scope)?;
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let wt = FoundWt::new(Wt::find);
    let found = wt.as_ref().map_err(Clone::clone)?;

    let bases = parallel::map(&paths, |path| Base::fetch(found, path));
    for (path, base) in paths.iter().zip(&bases) {
        for warning in &base.warnings {
            eprintln!("warning: {}: {warning}", project::name(config, path));
        }
    }
    let began = clock::now();
    let trigger = Trigger::Typed { at: began };
    for refreshed in refresh::refresh_projects(config, &store, &wt, &paths, trigger)? {
        let error = refreshed.error.map(|error| error.message);
        for message in error.into_iter().chain(refreshed.warnings) {
            eprintln!("warning: {}: {message}", refreshed.source);
        }
    }
    // A link can have changed meanwhile.
    let state = project::load_quietly(config, &store).unwrap_or(state);

    let myself = Myself::find();
    let projects: Vec<_> = paths.iter().zip(&bases).collect();
    let planned = parallel::map(&projects, |(path, base)| {
        let records = state.projects.get(**path).cloned().unwrap_or_default();
        let look = Look {
            config,
            path,
            records: &records,
            base,
            began,
            myself: &myself,
        };
        look.plan(found, request.branches)
    });

    let mut plan = Plan {
        worktrees: Vec::new(),
        errors: Vec::new(),
        keeps_named: false,
    };
    for (path, planned) in paths.iter().zip(planned) {
        match planned {
            Ok(worktrees) => plan.worktrees.extend(worktrees),
            Err(error) => plan.errors.push(ProjectError {
                project: project::name(config, path).to_owned(),
                project_path: (*path).to_owned(),
                error,
            }),
        }
    }
    // In a Project moira couldn't look at, there can be one.
    if plan.errors.is_empty() {
        check_found(request.branches, &plan.worktrees)?;
    }
    let is_kept = |planned: &Planned| planned.outcome == Outcome::Kept;
    plan.keeps_named = !request.branches.is_empty() && plan.worktrees.iter().any(is_kept);
    Ok(plan)
}

/// The state, and the paths of the Projects to look at.
fn choose(config: &Config, store: &Store, scope: &Scope) -> Result<(State, Vec<String>), Error> {
    let argument = match scope {
        Scope::Current => None,
        Scope::Project(argument) => Some(*argument),
        Scope::All => {
            let (state, _) = project::register(config, store)?;
            let paths = state.projects.keys();
            // A missing one has nothing to clean up.
            let paths = paths.filter(|path| project::exists(Path::new(path)));
            let paths = paths.cloned().collect();
            return Ok((state, paths));
        }
    };
    let (state, path, _) =
        project::choose(config, store, argument).map_err(|error| match (argument, error.kind) {
            (None, Kind::NotAProject) => Error::new(
                Kind::NotAProject,
                "this folder isn't in a Project: use --project, or --all for every Project",
            ),
            _ => error,
        })?;
    if !project::exists(Path::new(&path)) {
        let message = format!("there is no repo at {path} any more");
        return Err(Error::new(Kind::NotAProject, message));
    }
    Ok((state, vec![path]))
}

/// Fails if one of these branches has no worktree.
fn check_found(branches: &[String], planned: &[Planned]) -> Result<(), Error> {
    let has_none = |branch: &&String| !planned.iter().any(|planned| planned.branch == **branch);
    let missing: Vec<&str> = branches
        .iter()
        .filter(has_none)
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let message = format!("there is no Worktree for {}", missing.join(", "));
    Err(Error::new(Kind::Usage, message))
}

/// The default branch of a Project, as new as moira could get it.
struct Base {
    branch: Option<String>,
    warnings: Vec<String>,
}

impl Base {
    fn fetch(wt: &Wt, path: &str) -> Self {
        let branch = match wt.default_branch(path) {
            Ok(branch) => branch,
            Err(error) => {
                let message = format!("can't fetch the default branch: {}", error.message);
                return Self {
                    branch: None,
                    warnings: vec![message],
                };
            }
        };
        let fetched = project::fetch_branch(path, &branch);
        let warning = fetched
            .err()
            .map(|reason| format!("can't fetch {branch}, so it can be out of date: {reason}"));
        Self {
            branch: Some(branch),
            warnings: warning.into_iter().collect(),
        }
    }
}

/// Where moira itself runs.
struct Myself {
    folder: Option<PathBuf>,
    /// The Rex window with its pane, or why Rex can't tell. Asked for only once a
    /// Worktree has a Tab.
    window: LazyLock<Result<Option<String>, String>>,
}

impl Myself {
    fn find() -> Self {
        Self {
            folder: env::current_dir().ok(),
            window: LazyLock::new(|| {
                let pane = env::var("REX_BLOCK").unwrap_or_default();
                if pane.is_empty() {
                    return Ok(None);
                }
                match rex::window_of(&pane) {
                    Ok(window) => Ok(Some(window)),
                    Err(Unavailable::NotRunning) => Ok(None),
                    Err(Unavailable::CantTell(reason)) => Err(reason),
                }
            }),
        }
    }

    /// Whether moira runs in the worktree at this path with these Tabs.
    fn is_in(&self, path: &str, tabs: &[String]) -> Here {
        // git resolves symlinks, and so does the folder moira runs in, but not always.
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.into());
        if self.folder.as_ref().is_some_and(|folder| {
            folder.starts_with(&path)
                || fs::canonicalize(folder).is_ok_and(|folder| folder.starts_with(&path))
        }) {
            return Here::Yes;
        }
        if tabs.is_empty() {
            return Here::No;
        }
        match &*self.window {
            Ok(Some(window)) if tabs.contains(window) => Here::Yes,
            Ok(_) => Here::No,
            Err(reason) => Here::Unknown(reason.clone()),
        }
    }
}

/// One Project, looked at after the refresh.
struct Look<'a> {
    config: &'a Config,
    path: &'a str,
    records: &'a state::Project,
    base: &'a Base,
    /// When the refresh began. What the cache has from before could be wrong by now.
    began: Time,
    myself: &'a Myself,
}

impl Look<'_> {
    /// Decides about the worktrees of these branches, or else about all.
    fn plan(&self, wt: &Wt, branches: &[String]) -> Result<Vec<Planned>, Error> {
        let mut checkouts = wt.checkouts(self.path)?;
        checkouts.retain(|checkout| {
            let is_named = |branch| branches.contains(branch);
            branches.is_empty() || checkout.branch.as_ref().is_some_and(is_named)
        });
        checkouts.sort_by(|a, b| (&a.branch, &a.path).cmp(&(&b.branch, &b.path)));
        let prs = self.prs();
        let issues = self.issues(&checkouts);
        let planned = checkouts.into_iter().filter_map(|checkout| {
            // Without a branch it isn't a Worktree.
            let branch = checkout.branch.clone()?;
            let tabs = self.records.tabs(&branch);
            let issue = match issues.get(&branch) {
                None => LinkedIssue::Missing,
                Some(issue) => *issue,
            };
            let pr = prs.of(&branch);
            let facts = Facts {
                here: self.myself.is_in(&checkout.path, tabs),
                checkout: &checkout,
                default_branch: self.base.branch.as_deref(),
                pr,
                issue,
            };
            let decision = rules::decide(&facts, !branches.is_empty())?;
            let (outcome, reason, branch_outcome) = match decision {
                Decision::Remove { reason, branch } => (Outcome::WouldRemove, reason, branch),
                Decision::Keep(reason) => (Outcome::Kept, reason, None),
            };
            Some(Planned {
                project: project::name(self.config, self.path).to_owned(),
                project_path: self.path.to_owned(),
                outcome,
                reason,
                branch_outcome,
                tabs: tabs.to_vec(),
                mismatches: find_mismatch(issue, pr, &checkout).into_iter().collect(),
                warnings: self.base.warnings.clone(),
                head: checkout.head,
                branch,
            })
        });
        Ok(planned.collect())
    }

    /// What the refresh found out about the PRs, by branch.
    fn prs(&self) -> Prs {
        let Some(forge) = ForgeOf::find(self.config, self.path) else {
            return Prs::NoForge;
        };
        let source = ForgeFile::of(&forge).load();
        let fetched = source.project(self.path, &forge);
        let fresh = fetched.map(|fetched| fetched.fresh(self.began));
        Prs::Fetched(fresh.unwrap_or_default())
    }

    /// What the refresh found out about the Issues in the stored links, by branch.
    fn issues(&self, checkouts: &[Checkout]) -> BTreeMap<String, LinkedIssue> {
        let tracker = self.config.tracker(self.path);
        let source = tracker.map(|tracker| (TrackerFile::of(&tracker).load(), tracker.scope));
        let find = |key: &str| {
            let (source, scope) = source.as_ref()?;
            let issue = source.fresh_issue(scope, key, self.began)?;
            let category = self
                .config
                .state_category(self.path, &issue.state, issue.native_kind);
            Some(category.kind)
        };
        let branches = checkouts
            .iter()
            .filter_map(|checkout| checkout.branch.as_ref());
        branches
            .filter_map(|branch| {
                let kind = find(self.records.issue_key(branch)?);
                let issue = kind.map_or(LinkedIssue::Unknown, LinkedIssue::Is);
                Some((branch.clone(), issue))
            })
            .collect()
    }
}

enum Prs {
    NoForge,
    /// Without the branches the Forge didn't answer about.
    Fetched(BTreeMap<String, Option<PullRequest>>),
}

impl Prs {
    fn of(&self, branch: &str) -> Pr<'_> {
        match self {
            Self::NoForge => Pr::Missing,
            Self::Fetched(fresh) => match fresh.get(branch) {
                Some(Some(pr)) => Pr::Is(pr),
                Some(None) => Pr::Missing,
                None => Pr::Unknown,
            },
        }
    }
}

fn find_mismatch(issue: LinkedIssue, pr: Pr, checkout: &Checkout) -> Option<String> {
    let LinkedIssue::Is(kind) = issue else {
        return None;
    };
    let pr = match pr {
        Pr::Is(pr) => KnownPr::Is(pr.state),
        Pr::Missing => KnownPr::Missing,
        Pr::Unknown => KnownPr::Unknown,
    };
    let has_unmerged_commits = checkout.integration == Integration::None;
    Some(mismatch::find(kind, pr, has_unmerged_commits)?.to_string())
}

//! `moira cleanup`: which Worktrees are finished, and removing them.

mod removal;
mod rules;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cache::TrackerFile;
use crate::cache::forge::ForgeFile;
pub use crate::cleanup::removal::HookChoice;
pub use crate::cleanup::rules::{BranchOutcome, Reason};
use crate::cleanup::rules::{BranchPlan, Decision, Facts, InUse, LinkedIssue, Pr};
use crate::clock::{self, Time};
use crate::config::Config;
use crate::error::{Error, Kind};
use crate::forge::{self, ForgeOf, PullRequest};
use crate::parallel;
use crate::project;
use crate::refresh::{self, FoundWt, Trigger};
use crate::rex::OpenTab;
use crate::state::{self, State, Store};
use crate::tabs;
use crate::wt::{Hook, ListedWorktree, Wt};

pub struct Request<'a> {
    /// Without any, it is about the Cleanup candidates.
    pub branches: &'a [String],
    pub scope: Scope<'a>,
    /// Without branches, it is about every Worktree, as if the user had named each.
    pub includes_unfinished: bool,
    /// Only warns about a branch without a Worktree.
    pub skips_missing: bool,
    pub basis: Basis,
}

/// What a plan decides by.
pub enum Basis {
    /// All of it is fetched first.
    Fetched,
    /// What the last refresh found out, however old.
    Cached,
    /// What an earlier plan fetched, which said this about the only branch.
    Checked(Checked),
}

/// What a plan said about a Worktree, for removing just that without fetching again.
pub struct Checked {
    /// The `checked_at` of its report.
    pub at: Time,
    /// The ID of its last commit.
    pub head: Option<String>,
    /// The user was told that the branch stays.
    pub keeps_branch: bool,
}

/// The Projects to look at.
pub enum Scope<'a> {
    /// The one moira runs in.
    Current,
    /// By name or path.
    Project(&'a str),
    All,
}

/// What cleanup would do, and all it needs to do it.
pub struct Plan {
    pub report: Report,
    /// By the path of the Project.
    known: BTreeMap<String, Known>,
    myself: Myself,
    wt: Wt,
}

/// What cleanup would do or did.
#[derive(Serialize)]
pub struct Report {
    /// When moira began to fetch what it decided by.
    pub checked_at: Time,
    pub worktrees: Vec<Entry>,
    /// The Projects moira couldn't look at.
    pub errors: Vec<ProjectError>,
    /// What moira couldn't fetch, in words for the user. A Worktree can be missing because
    /// of it.
    pub warnings: Vec<String>,
    /// The hooks nobody approved in the Projects with something to remove. Only a dry run
    /// that would run them has any.
    pub hooks: Vec<ProjectHooks>,
    /// Whether the user named the branches.
    #[serde(skip)]
    pub names_branches: bool,
}

impl Report {
    pub fn count_to_remove(&self) -> usize {
        let entries = self.worktrees.iter();
        entries
            .filter(|entry| entry.outcome == Outcome::WouldRemove)
            .count()
    }

    /// Whether moira couldn't do all the user asked for.
    pub fn has_failed(&self) -> bool {
        let is_failure = |entry: &Entry| match entry.outcome {
            Outcome::Failed => true,
            Outcome::Kept => self.names_branches,
            Outcome::WouldRemove | Outcome::Removed => false,
        };
        !self.errors.is_empty() || self.worktrees.iter().any(is_failure)
    }
}

#[derive(Serialize)]
pub struct ProjectError {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub error: Error,
}

/// What a removal would run in a Project although nobody approved it.
#[derive(Serialize)]
pub struct ProjectHooks {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub hooks: Vec<Hook>,
    /// Why moira can't read them.
    pub error: Option<Error>,
}

/// What would happen to a Worktree, or did.
#[derive(Serialize)]
pub struct Entry {
    /// The Project's name.
    pub project: String,
    pub project_path: String,
    pub branch: String,
    pub path: String,
    pub outcome: Outcome,
    pub reason: Reason,
    /// None if the Worktree is still there, or nobody can tell yet or any more.
    pub branch_outcome: Option<BranchOutcome>,
    /// The ID of its last commit.
    pub head: Option<String>,
    /// The Rex window IDs of its Tabs as recorded.
    pub tabs: Vec<String>,
    /// What runs in the Tabs that are closed with it, in words for the user.
    pub programs: Vec<String>,
    /// What disagrees about whether its work is over, in words for the user.
    pub mismatches: Vec<String>,
    /// What moira couldn't do for it or for the whole Project, in words for the user.
    pub warnings: Vec<String>,
    /// None if it is kept.
    #[serde(skip)]
    branch_plan: Option<BranchPlan>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    WouldRemove,
    Removed,
    Kept,
    /// Removing it didn't work.
    Failed,
}

/// Decides about each Worktree. It removes nothing.
pub fn plan(config: &Config, request: &Request) -> Result<Plan, Error> {
    let store = Store::open()?;
    let (state, paths) = choose(config, &store, &request.scope)?;
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let wt = FoundWt::new(Wt::find);
    let found = wt.as_ref().map_err(Clone::clone)?;

    let fetches = matches!(request.basis, Basis::Fetched);
    let bases = parallel::map(&paths, |path| {
        if fetches {
            Base::fetch(config, found, path)
        } else {
            Base::read(found, path)
        }
    });
    let mut warnings = Vec::new();
    let mut warn = |warning: String| {
        eprintln!("warning: {warning}");
        warnings.push(warning);
    };
    for (path, base) in paths.iter().zip(&bases) {
        for warning in &base.warnings {
            warn(format!("{}: {warning}", project::name(config, path)));
        }
    }
    let began = match &request.basis {
        Basis::Fetched => clock::now(),
        // Nothing in the cache is from before that.
        Basis::Cached => 0,
        Basis::Checked(checked) => checked.at,
    };
    if fetches {
        let trigger = Trigger::Typed { at: began };
        for refreshed in refresh::refresh_projects(config, &store, &wt, &paths, trigger)? {
            let error = refreshed.error.map(|error| error.message);
            for message in error.into_iter().chain(refreshed.warnings) {
                warn(format!("{}: {message}", refreshed.source));
            }
        }
    }
    // A link can have changed meanwhile.
    let state = project::load_quietly(config, &store).unwrap_or(state);

    let myself = Myself::find();
    let projects: Vec<_> = paths.iter().zip(&bases).collect();
    let looked = parallel::map(&projects, |(path, base)| {
        let records = state.projects.get(**path).cloned().unwrap_or_default();
        let context = ProjectContext {
            config,
            path,
            records: &records,
            base,
            began,
            myself: &myself,
        };
        context.plan(found, request.branches, request.includes_unfinished)
    });

    let mut known = BTreeMap::new();
    let mut report = Report {
        checked_at: began,
        worktrees: Vec::new(),
        errors: Vec::new(),
        warnings,
        hooks: Vec::new(),
        names_branches: !request.branches.is_empty(),
    };
    for (path, looked) in paths.iter().zip(looked) {
        match looked {
            Ok((worktrees, facts)) => {
                report.worktrees.extend(worktrees);
                known.insert((*path).to_owned(), facts);
            }
            Err(error) => report.errors.push(ProjectError {
                project: project::name(config, path).to_owned(),
                project_path: (*path).to_owned(),
                error,
            }),
        }
    }
    // In a Project moira couldn't look at, there can be one.
    if report.errors.is_empty() {
        let missing = find_missing(request.branches, &report.worktrees);
        if !missing.is_empty() {
            let message = format!("there is no Worktree for {}", missing.join(", "));
            if !request.skips_missing {
                return Err(Error::new(Kind::Usage, message));
            }
            let names = paths.iter().map(|path| project::name(config, path));
            let warning = format!("{}: {message}", names.collect::<Vec<_>>().join(", "));
            eprintln!("warning: {warning}");
            report.warnings.push(warning);
        }
    }
    if let Basis::Checked(checked) = &request.basis {
        for entry in &mut report.worktrees {
            entry.keep_to(checked);
        }
    }
    Ok(Plan {
        report,
        known,
        myself,
        wt: found.clone(),
    })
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
            let mut paths: Vec<String> = paths.cloned().collect();
            // As `moira list` has them.
            paths.sort_by(|a, b| (project::name(config, a), a).cmp(&(project::name(config, b), b)));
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

/// Those of these branches that have no worktree.
fn find_missing<'a>(branches: &'a [String], entries: &[Entry]) -> Vec<&'a str> {
    let has_none = |branch: &&String| !entries.iter().any(|entry| entry.branch == **branch);
    let missing = branches.iter().filter(has_none);
    missing.map(String::as_str).collect()
}

/// What moira finds out about a Project before the refresh.
struct Base {
    /// The default branch, as new as moira could get it.
    branch: Option<String>,
    /// What it couldn't do for the whole Project, in words for the user.
    warnings: Vec<String>,
}

impl Base {
    /// What is known without fetching.
    fn read(wt: &Wt, path: &str) -> Self {
        match wt.default_branch(path) {
            Ok(branch) => Self {
                branch: Some(branch),
                warnings: Vec::new(),
            },
            Err(error) => Self {
                branch: None,
                warnings: vec![format!("can't find the default branch: {}", error.message)],
            },
        }
    }

    fn fetch(config: &Config, wt: &Wt, path: &str) -> Self {
        let mut base = Self::read(wt, path);
        if let Some(branch) = &base.branch
            && let Err(reason) = project::fetch_branch(path, branch)
        {
            base.warnings.push(format!(
                "can't fetch {branch}, so it can be out of date: {reason}"
            ));
        }
        if let Some(host) = forge::unknown_host(config, path) {
            base.warnings.push(format!(
                "can't look for open PRs, because moira knows no Forge at {host}"
            ));
        }
        base
    }
}

/// Where moira itself runs.
struct Myself {
    folder: Option<PathBuf>,
    /// The ID of its pane in Rex, if it has one.
    pane: Option<String>,
}

impl Myself {
    fn find() -> Self {
        Self {
            folder: env::current_dir().ok(),
            pane: env::var("REX_BLOCK").ok().filter(|pane| !pane.is_empty()),
        }
    }

    fn is_in_folder(&self, path: &str) -> bool {
        // git resolves symlinks, and so does the folder moira runs in, but not always.
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.into());
        self.folder.as_ref().is_some_and(|folder| {
            folder.starts_with(&path)
                || fs::canonicalize(folder).is_ok_and(|folder| folder.starts_with(&path))
        })
    }

    fn is_in_tab(&self, tab: &OpenTab) -> bool {
        let mut panes = tab.panes.iter();
        self.pane.is_some() && panes.any(|pane| Some(&pane.id) == self.pane.as_ref())
    }

    /// What would be disturbed by removing the worktree at this path with these open Tabs.
    /// Instead of them, there can be the reason why nobody knows them.
    fn find_use(&self, path: &str, tabs: Result<&[&OpenTab], &str>) -> InUse {
        if self.is_in_folder(path) {
            return InUse::ByMoira;
        }
        let tabs = match tabs {
            Ok(tabs) => tabs,
            Err(reason) => return InUse::Unknown(reason.to_owned()),
        };
        if tabs.iter().any(|tab| self.is_in_tab(tab)) {
            return InUse::ByMoira;
        }
        tabs::describe_active_agent(tabs.iter().copied()).map_or(InUse::No, InUse::ByAgent)
    }
}

/// What only the refresh finds out about a Project, so that it isn't asked for again before
/// each removal.
struct Known {
    default_branch: Option<String>,
    prs: Prs,
    issues: BTreeMap<String, LinkedIssue>,
}

impl Known {
    fn facts<'a>(&'a self, branch: &str, worktree: &'a ListedWorktree, in_use: InUse) -> Facts<'a> {
        Facts {
            worktree,
            default_branch: self.default_branch.as_deref(),
            in_use,
            pr: self.prs.of(branch),
            issue: match self.issues.get(branch) {
                None => LinkedIssue::Missing,
                Some(issue) => *issue,
            },
        }
    }
}

/// What deciding about the Worktrees of one Project needs, after the refresh.
struct ProjectContext<'a> {
    config: &'a Config,
    path: &'a str,
    records: &'a state::Project,
    base: &'a Base,
    /// When the refresh began. What the cache has from before could be wrong by now.
    began: Time,
    myself: &'a Myself,
}

impl ProjectContext<'_> {
    /// Decides about the worktrees of these branches, or else about all, of which it only has
    /// something to say about the Finished ones unless it `includes_unfinished`. Also returns
    /// what it decided by.
    fn plan(
        &self,
        wt: &Wt,
        branches: &[String],
        includes_unfinished: bool,
    ) -> Result<(Vec<Entry>, Known), Error> {
        let mut worktrees = wt.worktrees(self.path)?;
        worktrees.retain(|worktree| {
            let is_named = |branch| branches.contains(branch);
            if branches.is_empty() {
                // Nobody named the main one, which isn't a Worktree to moira.
                return !(includes_unfinished && worktree.is_main);
            }
            worktree.branch.as_ref().is_some_and(is_named)
        });
        worktrees.sort_by(|a, b| (&a.branch, &a.path).cmp(&(&b.branch, &b.path)));
        let known = Known {
            default_branch: self.base.branch.clone(),
            prs: self.prs(),
            issues: self.issues(&worktrees),
        };
        let recorded = worktrees
            .iter()
            .filter_map(|worktree| worktree.branch.as_ref())
            .flat_map(|branch| self.records.tabs(branch).to_vec());
        // Without a server, nothing runs in them.
        let open = tabs::read(&recorded.collect::<Vec<_>>()).map(Option::unwrap_or_default);
        let is_named = includes_unfinished || !branches.is_empty();
        let entries = worktrees
            .into_iter()
            .filter_map(|worktree| self.decide(worktree, &known, open.as_deref(), is_named));
        let entries = entries.collect();
        Ok((entries, known))
    }

    /// None if there is nothing to say about it.
    fn decide(
        &self,
        worktree: ListedWorktree,
        known: &Known,
        open: Result<&[OpenTab], &String>,
        is_named: bool,
    ) -> Option<Entry> {
        // Without a branch it isn't a Worktree.
        let branch = worktree.branch.clone()?;
        let recorded = self.records.tabs(&branch);
        let open: Result<Vec<&OpenTab>, &str> = match open {
            Ok(open) => Ok(open
                .iter()
                .filter(|tab| recorded.contains(&tab.id))
                .collect()),
            Err(_) if recorded.is_empty() => Ok(Vec::new()),
            Err(reason) => Err(reason),
        };
        let in_use = self
            .myself
            .find_use(&worktree.path, open.as_deref().map_err(|reason| *reason));
        let facts = known.facts(&branch, &worktree, in_use);
        let mismatch = facts.mismatch().map(|mismatch| mismatch.to_string());
        let (outcome, reason, branch_plan) = match rules::decide(&facts, is_named)? {
            Decision::Remove { reason, branch } => (Outcome::WouldRemove, reason, Some(branch)),
            Decision::Keep(reason) => (Outcome::Kept, reason, None),
        };
        let programs = match (outcome, &open) {
            (Outcome::WouldRemove, Ok(open)) => tabs::list_programs(&worktree.path, open),
            _ => Vec::new(),
        };
        Some(Entry {
            project: project::name(self.config, self.path).to_owned(),
            project_path: self.path.to_owned(),
            outcome,
            reason,
            branch_outcome: branch_plan.and_then(BranchPlan::expected),
            tabs: recorded.to_vec(),
            programs,
            mismatches: mismatch.into_iter().collect(),
            warnings: self.base.warnings.clone(),
            branch_plan,
            path: worktree.path,
            head: worktree.head,
            branch,
        })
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
    fn issues(&self, worktrees: &[ListedWorktree]) -> BTreeMap<String, LinkedIssue> {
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
        let branches = worktrees
            .iter()
            .filter_map(|worktree| worktree.branch.as_ref());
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

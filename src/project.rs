//! Which repo is which Project.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{self, Path};
use std::time::Duration;

use crate::config::Config;
use crate::error::{Error, Kind};
use crate::parallel;
use crate::process;
use crate::state::{State, Store};

const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// What to say when there is no Project.
pub const NONE_YET: &str = "No Projects yet. Name a git repo in the config or run moira inside it.";

/// Registers the Projects of the config and the one moira runs in, as far as they are
/// new. Returns the state and the path of the current one, or None outside a repo.
pub fn register(config: &Config, store: &Store) -> Result<(State, Option<String>), Error> {
    let state = store.read()?;
    let current = current();
    let named = unregistered(config, &state);
    warn_of_paths(&named);
    let mut new = new_projects(named, &state);
    new.extend(
        current
            .clone()
            .filter(|path| !state.projects.contains_key(path)),
    );
    if new.is_empty() {
        return Ok((state, current));
    }
    let state = store.update(|state| {
        for path in &new {
            state.project_mut(path);
        }
    })?;
    Ok((state, current))
}

/// Reads the state and adds the Projects of the config, for a command that doesn't
/// write it. Warns about their paths as `register` does.
pub fn load(config: &Config, store: &Store) -> Result<State, Error> {
    let state = store.read()?;
    let named = unregistered(config, &state);
    warn_of_paths(&named);
    Ok(with_projects(state, named))
}

/// The same without the warnings, for whoever reads it again and again.
pub fn load_quietly(config: &Config, store: &Store) -> Result<State, Error> {
    let state = store.read()?;
    let named = unregistered(config, &state);
    Ok(with_projects(state, named))
}

/// The paths of the Projects that only the config names, not this state.
pub fn only_in_config(config: &Config, state: &State) -> Vec<String> {
    new_projects(unregistered(config, state), state)
}

/// A repo the config names, which isn't a Project in the state under that path.
struct Named<'a> {
    /// The path in the config.
    path: &'a str,
    /// The path that would identify the Project there. None if there is no main worktree.
    main: Option<String>,
}

/// The paths of the Projects these would add to the state.
fn new_projects(named: Vec<Named>, state: &State) -> Vec<String> {
    let mains = named.into_iter().filter_map(|named| named.main);
    // The config can spell the path of a registered one differently.
    mains
        .filter(|main| !state.projects.contains_key(main))
        .collect()
}

fn with_projects(mut state: State, named: Vec<Named>) -> State {
    for main in named.into_iter().filter_map(|named| named.main) {
        state.project_mut(&main);
    }
    state
}

/// Warns about the paths in the config that don't identify a Project.
fn warn_of_paths(named: &[Named]) {
    for Named { path, main } in named {
        match main {
            Some(main) if main != path => {
                eprintln!("warning: the config names {path}, which git calls {main}: use that");
            }
            // The config already warned of a missing path.
            None if Path::new(path).exists() => eprintln!(
                "warning: the config names {path}, which isn't the main worktree of a git repo, \
                 so it isn't a Project"
            ),
            _ => {}
        }
    }
}

/// The repos in the config whose paths there aren't Projects in the state.
fn unregistered<'a>(config: &'a Config, state: &State) -> Vec<Named<'a>> {
    let paths = config.project_paths();
    let paths: Vec<&str> = paths
        .filter(|path| !state.projects.contains_key(*path))
        .collect();
    let mains = parallel::map(&paths, |path| {
        let folder = Path::new(path);
        exists(folder).then(|| as_main_worktree(folder)).flatten()
    });
    let named = paths.into_iter().zip(mains);
    named.map(|(path, main)| Named { path, main }).collect()
}

/// The path of the repo moira runs in, which doesn't have to be a Project yet.
fn current() -> Option<String> {
    env::current_dir()
        .map_err(|error| error.to_string())
        .and_then(|folder| main_worktree(&folder))
        .unwrap_or_else(|message| {
            eprintln!("warning: can't tell which Project this folder is in: {message}");
            None
        })
}

/// The path of the Project a command is about: the one its `--project` means, or
/// else the one moira runs in. It registers that one and those of the config if they
/// are new. Also returns the state, which has that Project, and whether moira runs in it.
pub fn choose(
    config: &Config,
    store: &Store,
    argument: Option<&str>,
) -> Result<(State, String, bool), Error> {
    choose_or(config, store, argument, |_| Ok(None))
}

/// The same for a command about an Issue or a branch. Outside a Project, a key
/// chooses the only one whose Issues have such keys.
pub fn choose_for(
    config: &Config,
    store: &Store,
    argument: Option<&str>,
    target: &str,
) -> Result<(State, String, bool), Error> {
    choose_or(config, store, argument, |state| {
        find_by_key(config, state, target)
    })
}

/// `fallback` finds the Project if there is no argument and no current one.
fn choose_or(
    config: &Config,
    store: &Store,
    argument: Option<&str>,
    fallback: impl FnOnce(&State) -> Result<Option<String>, Error>,
) -> Result<(State, String, bool), Error> {
    let (state, current) = register(config, store)?;
    let path = pick(config, &state, argument, current.as_deref(), fallback)?;
    let is_current = current.as_ref() == Some(&path);
    Ok((state, path, is_current))
}

/// The path `choose_for` returns, without adding a new Project to the state.
pub fn find_for(
    config: &Config,
    state: &State,
    argument: Option<&str>,
    target: &str,
) -> Result<String, Error> {
    pick(config, state, argument, current().as_deref(), |state| {
        find_by_key(config, state, target)
    })
}

/// The same for several arguments. Without one, it is the one Project of `find_for`.
pub fn find_all_for(
    config: &Config,
    state: &State,
    arguments: &[String],
    target: &str,
) -> Result<Vec<String>, Error> {
    if arguments.is_empty() {
        return Ok(vec![find_for(config, state, None, target)?]);
    }
    let paths = arguments
        .iter()
        .map(|argument| find(config, state, argument).map(str::to_owned));
    paths.collect()
}

fn pick(
    config: &Config,
    state: &State,
    argument: Option<&str>,
    current: Option<&str>,
    fallback: impl FnOnce(&State) -> Result<Option<String>, Error>,
) -> Result<String, Error> {
    match (argument, current) {
        (Some(argument), _) => Ok(find(config, state, argument)?.to_owned()),
        (None, Some(current)) => Ok(current.to_owned()),
        (None, None) => fallback(state)?.ok_or_else(|| {
            Error::new(
                Kind::NotAProject,
                "this folder isn't in a Project: run moira inside a git repo, or use --project",
            )
        }),
    }
}

/// The only Project whose Issues have keys such as this one.
fn find_by_key(config: &Config, state: &State, argument: &str) -> Result<Option<String>, Error> {
    let has_key = |path: &&str| {
        let format = config.key_format(path);
        format.is_some_and(|format| format.parse(argument).is_some())
    };
    let paths = state.projects.keys().map(String::as_str);
    let found: Vec<&str> = paths.filter(has_key).collect();
    match found[..] {
        [] => Ok(None),
        [path] => Ok(Some(path.to_owned())),
        _ => {
            let message = format!(
                "several Projects can have {argument}, choose one with --project: {}",
                found.join(", ")
            );
            Err(Error::new(Kind::AmbiguousProject, message))
        }
    }
}

/// The path that identifies the Project `folder` is in: its main worktree, or
/// the repo itself if it is bare. None outside a repo.
pub fn main_worktree(folder: &Path) -> Result<Option<String>, String> {
    let list = match git(folder, &["worktree", "list", "--porcelain", "-z"]) {
        Err(message) if message.contains("not a git repository") => return Ok(None),
        list => list?,
    };
    // git lists the main worktree first. An empty field ends its entry.
    let mut fields = list.split('\0').take_while(|field| !field.is_empty());
    let path = fields
        .next()
        .and_then(|field| field.strip_prefix("worktree "))
        .ok_or("can't read the output of `git worktree list`")?;
    if fields.any(|field| field == "bare") {
        return Ok(Some(path.to_owned()));
    }
    // In a submodule that was the repo's folder inside `.git/modules`.
    top_level(Path::new(path)).map(Some)
}

/// The path of the worktree `folder` is in. It fails in the repo's own folder, such
/// as `.git`, which is in none.
fn top_level(folder: &Path) -> Result<String, String> {
    let path = git(folder, &["rev-parse", "--show-toplevel"])?;
    Ok(path.strip_suffix('\n').unwrap_or(&path).to_owned())
}

/// The path of the main worktree of the repo `folder` is in, which doesn't have to be
/// a Project, and the branch of the Worktree there. None in a main worktree, a detached
/// one, or no repo. It asks git, because `wt list` can't tell where a folder belongs.
pub fn worktree_at(folder: &Path) -> Result<Option<(String, String)>, String> {
    let Some(project) = main_worktree(folder)? else {
        return Ok(None);
    };
    if top_level(folder).map_or(true, |path| path == project) {
        return Ok(None);
    }
    Ok(branch_at(folder)?.map(|branch| (project, branch)))
}

/// Whether the main worktree at `path` is still there. A folder left without
/// its repo doesn't count: git would find a repo around it.
pub fn exists(path: &Path) -> bool {
    path.join(".git").exists() || path.join("HEAD").exists()
}

/// The path that would identify a Project at this folder. None unless the folder is
/// itself a main worktree, or a bare repo.
pub fn as_main_worktree(folder: &Path) -> Option<String> {
    let main = main_worktree(folder).ok()??;
    // git resolves symlinks.
    (fs::canonicalize(folder).ok()? == Path::new(&main)).then_some(main)
}

/// A Project's name: the one in the config, or else its folder's.
pub fn name<'a>(config: &'a Config, path: &'a str) -> &'a str {
    let folder = || Path::new(path).file_name()?.to_str();
    config.project_name(path).or_else(folder).unwrap_or(path)
}

/// The Projects a command about all of them is asked for: the one its
/// `--project` means, or else every one.
pub fn select<'a>(
    config: &Config,
    state: &'a State,
    argument: Option<&str>,
) -> Result<Vec<&'a str>, Error> {
    match argument {
        Some(argument) => Ok(vec![find(config, state, argument)?]),
        None => Ok(state.projects.keys().map(String::as_str).collect()),
    }
}

/// Finds the Project a `--project` argument means, by name or else by path.
pub fn find<'a>(config: &Config, state: &'a State, argument: &str) -> Result<&'a str, Error> {
    let paths = || state.projects.keys().map(String::as_str);
    let named: Vec<_> = paths()
        .filter(|path| name(config, path) == argument)
        .collect();
    match named[..] {
        [path] => return Ok(path),
        [] => {}
        _ => {
            let message = format!(
                "several Projects are named {argument}, use a path: {}",
                named.join(", ")
            );
            return Err(Error::new(Kind::AmbiguousProject, message));
        }
    }
    // The path itself comes first, since a missing Project has no repo to ask.
    let absolute = path::absolute(argument).ok();
    paths()
        .find(|path| absolute.as_deref() == Some(Path::new(path)))
        .or_else(|| {
            let main = main_worktree(Path::new(argument)).ok()??;
            paths().find(|path| *path == main)
        })
        .ok_or_else(|| {
            let message = format!(
                "{argument} isn't a Project: name it in the config or run moira inside its repo \
                 once to add it"
            );
            Error::new(Kind::NotAProject, message)
        })
}

/// Fails unless git accepts this as the name of a new branch.
pub fn check_branch_name(name: &str) -> Result<(), Error> {
    if is_branch_name(name) {
        return Ok(());
    }
    let message = format!("{name} isn't a branch name");
    Err(Error::new(Kind::Usage, message))
}

fn is_branch_name(name: &str) -> bool {
    // git takes `@`, but to wt it is the current worktree. The full reference
    // leaves no room for other shortcuts, such as `@{-1}`.
    let reference = format!("refs/heads/{name}");
    name != "@"
        && !name.starts_with('-')
        && git(Path::new("."), &["check-ref-format", &reference]).is_ok()
}

/// Fails if the branch is checked out in the main worktree, which is the
/// Project itself and not one of its Worktrees.
pub fn check_not_main(project: &str, branch: &str) -> Result<(), Error> {
    if main_branch(project)?.as_deref() == Some(branch) {
        let message = format!("{branch} is checked out in the Project's main worktree, {project}");
        return Err(Error::new(Kind::Usage, message));
    }
    Ok(())
}

/// The branch checked out in the main worktree. None in a bare repo.
fn main_branch(project: &str) -> Result<Option<String>, Error> {
    let list = git_in_project(project, &["worktree", "list", "--porcelain", "-z"])?;
    let mut fields = list.split('\0').take_while(|field| !field.is_empty());
    let branch = fields.find_map(|field| field.strip_prefix("branch refs/heads/"));
    Ok(branch.map(str::to_owned))
}

/// The branch checked out in the folder moira runs in. None if it is detached.
pub fn current_branch() -> Result<Option<String>, Error> {
    branch_at(Path::new(".")).map_err(|reason| cant_read_branches(".", &reason))
}

/// The branch checked out in the worktree `folder` is in. None if it is detached.
fn branch_at(folder: &Path) -> Result<Option<String>, String> {
    let branch = git(folder, &["branch", "--show-current"])?;
    let branch = branch.trim_end();
    Ok((!branch.is_empty()).then(|| branch.to_owned()))
}

/// The URL of the remote `origin` of the Project at this path, if it has one.
pub fn origin(project: &str) -> Option<String> {
    let url = git(Path::new(project), &["remote", "get-url", "origin"]).ok()?;
    Some(url.trim_end().to_owned())
}

/// Fetches a branch of the Project at this path from where it is made, which is the
/// remote it tracks or else `origin`. Only its remote-tracking branch changes, whatever
/// the user's settings say. Without a remote there is nothing to do.
pub fn fetch_branch(project: &str, branch: &str) -> Result<(), String> {
    let folder = Path::new(project);
    let format = "--format=%(upstream:remotename) %(upstream:remoteref) %(upstream)";
    let local = format!("refs/heads/{branch}");
    let tracked = git(folder, &["for-each-ref", format, &local])?;
    let tracked: Vec<&str> = tracked
        .lines()
        .next()
        .unwrap_or_default()
        .split(' ')
        .collect();
    let (remote, refspec) = match tracked[..] {
        [remote, there, here] if here.starts_with("refs/remotes/") => {
            (remote, format!("+{there}:{here}"))
        }
        _ => {
            if !git(folder, &["remote"])?
                .lines()
                .any(|name| name == "origin")
            {
                return Ok(());
            }
            ("origin", format!("+{local}:refs/remotes/origin/{branch}"))
        }
    };
    let mut command = process::in_repo("git", folder);
    command
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["fetch", "--quiet", "--no-prune", "--no-tags"])
        .args(["--no-recurse-submodules", "--no-write-fetch-head"])
        // Without it, git also updates what the settings map the branch to.
        .args(["--refmap=", remote, &refspec]);
    let output = process::output_within(FETCH_TIMEOUT, command)
        .map_err(|error| format!("can't run `git`: {error}"))?
        .ok_or_else(|| format!("it took over {} s", FETCH_TIMEOUT.as_secs()))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(())
}

/// The remote a branch is pushed to, as far as git's settings tell.
pub struct PushRemote {
    pub url: String,
    /// The branch's name there.
    pub branch: String,
    /// False if the branch only tracks another one there, such as the one it was
    /// made from. It can be pushed elsewhere then.
    pub is_certain: bool,
}

/// The remotes of the branches of the Project at this path. A branch git has no
/// setting for is missing.
pub fn push_remotes(project: &str) -> HashMap<String, PushRemote> {
    let read = |args: &[&str]| git(Path::new(project), args).unwrap_or_default();
    let remotes = read(&["remote", "--verbose"]);
    let remotes: HashMap<&str, &str> = remotes
        .lines()
        .filter_map(|line| line.strip_suffix(" (push)")?.split_once('\t'))
        .collect();
    let format = "--format=%(refname:lstrip=2) %(push:remotename) %(push) \
                  %(upstream:remotename) %(upstream:remoteref)";
    let branches = read(&["for-each-ref", format, "refs/heads"]);
    let remote = |line: &str| {
        let mut fields = line.split(' ');
        let (branch, remote, pushed) = (fields.next()?, fields.next()?, fields.next()?);
        if remote.is_empty() {
            return None;
        }
        // Empty if git can't tell, which mostly means the same name.
        let there = pushed.strip_prefix("refs/remotes/");
        let there = there.and_then(|there| there.strip_prefix(remote)?.strip_prefix('/'));
        let there = there.unwrap_or(branch);
        let tracks_another = fields.next() == Some(remote)
            && fields.next()?.strip_prefix("refs/heads/") != Some(there);
        let remote = PushRemote {
            // Without a name, as for the PR of a fork, the setting is the URL itself.
            url: (*remotes.get(remote).unwrap_or(&remote)).to_owned(),
            branch: there.to_owned(),
            is_certain: !tracks_another,
        };
        Some((branch.to_owned(), remote))
    };
    branches.lines().filter_map(remote).collect()
}

/// Where a branch exists.
pub struct Found {
    pub here: bool,
    pub on_a_remote: bool,
}

pub fn find_branch(project: &str, branch: &str) -> Result<Found, Error> {
    let local = format!("refs/heads/{branch}");
    let remote = format!("refs/remotes/*/{branch}");
    let args = ["for-each-ref", "--format=%(refname)", &local, &remote];
    let found = git_in_project(project, &args)?;
    Ok(Found {
        // Without a wildcard, git also matches the branches below that name.
        here: found.lines().any(|name| name == local),
        on_a_remote: found.lines().any(|name| name.starts_with("refs/remotes/")),
    })
}

/// The ID of the last commit of a local branch. None if there is no such branch.
pub fn last_commit(project: &str, branch: &str) -> Result<Option<String>, Error> {
    let name = format!("refs/heads/{branch}");
    let args = ["for-each-ref", "--format=%(refname) %(objectname)", &name];
    let found = git_in_project(project, &args)?;
    // Git also matches the branches below that name.
    let mut branches = found.lines().filter_map(|line| line.split_once(' '));
    Ok(branches
        .find(|(found, _)| *found == name)
        .map(|(_, commit)| commit.to_owned()))
}

/// Reads something about the branches of the Project at this path.
fn git_in_project(project: &str, args: &[&str]) -> Result<String, Error> {
    git(Path::new(project), args).map_err(|reason| cant_read_branches(project, &reason))
}

fn cant_read_branches(project: &str, reason: &str) -> Error {
    let message = format!("can't read the branches of {project}: {reason}");
    Error::new(Kind::NotAProject, message)
}

fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = process::in_repo("git", folder)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .map_err(|error| format!("can't run `git`: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    String::from_utf8(output.stdout).map_err(|_| "the repo's path isn't UTF-8".to_owned())
}

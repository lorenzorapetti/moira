//! The Forge of a Project, found from its git remote or the config, and the PRs there.

pub mod github;

use std::fmt::{self, Display, Formatter};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::{Config, ForgeAccess};
use crate::error::Error;
use crate::parallel;
use crate::project;

/// A PR as its Forge has it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PrState,
    pub draft: bool,
    /// The branch it is for merging into.
    pub base: String,
    /// The ID of its last commit.
    pub head_commit: String,
    /// None if its repository requires no review and nobody asked for changes.
    pub reviews: Option<Reviews>,
    pub mergeability: Mergeability,
    /// None if its last commit has no checks.
    pub checks: Option<Checks>,
}

/// What came of looking for the PR of a branch. None if it has no PR.
pub type PrResult = Result<Option<PullRequest>, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Merged,
    /// Without merging.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reviews {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeability {
    Mergeable,
    Conflict,
    /// The Forge is still computing it, or doesn't any more.
    Unknown,
}

/// The checks of a PR's last commit, summed up.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Checks {
    pub state: ChecksState,
    #[serde(flatten)]
    pub counts: Counts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksState {
    Passed,
    Failed,
    Pending,
    Cancelled,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Counts {
    pub passed: u32,
    pub failed: u32,
    pub pending: u32,
    pub cancelled: u32,
    pub skipped: u32,
}

impl Counts {
    /// The sum of all checks, in the order of `gh pr checks`: what failed
    /// matters most. None without any.
    pub fn sum_up(self) -> Option<Checks> {
        let state = match self {
            Self { failed: 1.., .. } => ChecksState::Failed,
            Self { pending: 1.., .. } => ChecksState::Pending,
            Self { cancelled: 1.., .. } => ChecksState::Cancelled,
            Self { passed: 1.., .. } | Self { skipped: 1.., .. } => ChecksState::Passed,
            _ => return None,
        };
        Some(Checks {
            state,
            counts: self,
        })
    }
}

/// Which software a Forge runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    Github,
}

/// The Forge of one Project.
pub struct ForgeOf<'a> {
    pub host: &'a str,
    pub kind: ForgeKind,
    pub access: &'a ForgeAccess,
    /// Where its PRs are.
    pub repository: Repository,
    /// Whose repository `origin` is, which can be a fork. Under an alias from the
    /// ssh config it could also be on another host, so there can be two.
    origin_owners: Vec<String>,
}

/// Where the commits of a PR come from.
pub struct Head {
    pub branch: String,
    /// The branch's name in that repository, mostly the same.
    pub pushed_as: String,
    /// Whose repository the branch can be in. Others can have the same branch.
    pub owners: Vec<String>,
}

impl<'a> ForgeOf<'a> {
    /// Finds the Forge of the Project at this path: the one in the config, or
    /// else the one `origin` points to, if moira knows it.
    pub fn find(config: &'a Config, path: &str) -> Option<Self> {
        let url = project::origin(path);
        let origin = url.as_deref().and_then(parse);
        let (host, repository) = match config.chosen_forge(path) {
            Some(chosen) => (chosen.host.as_str(), chosen.repository.clone()),
            None => origin.clone()?,
        };
        let (host, access) = config.forge_access(host)?;
        let origin_owners = match origin {
            Some((origin, own)) if origin.eq_ignore_ascii_case(host) => vec![own.owner],
            Some((_, own)) => vec![repository.owner.clone(), own.owner],
            None => vec![repository.owner.clone()],
        };
        Some(Self {
            host,
            kind: ForgeKind::Github,
            access,
            repository,
            origin_owners,
        })
    }

    /// Where the PRs of these branches of the Project come from: the repository
    /// each is pushed to, or else `origin`.
    pub fn heads(&self, path: &str, branches: Vec<String>) -> Vec<Head> {
        let remotes = project::push_remotes(path);
        let owners = |branch: &str| {
            let remote = remotes.get(branch);
            let owner = remote.and_then(|remote| {
                let (host, repository) = parse(&remote.url)?;
                let is_here = host.eq_ignore_ascii_case(self.host);
                is_here.then_some(repository.owner)
            });
            let is_certain = owner.is_some() && remote.is_some_and(|remote| remote.is_certain);
            let origin = self.origin_owners.iter().filter(|_| !is_certain);
            owner.into_iter().chain(origin.cloned()).collect()
        };
        branches
            .into_iter()
            .map(|branch| Head {
                owners: owners(&branch),
                pushed_as: remotes
                    .get(&branch)
                    .map_or_else(|| branch.clone(), |remote| remote.branch.clone()),
                branch,
            })
            .collect()
    }
}

/// The Projects at these paths that have a Forge. This asks git about each.
pub fn of_projects<'a>(config: &'a Config, paths: &[&'a str]) -> Vec<(&'a str, ForgeOf<'a>)> {
    let find = |path: &&'a str| {
        // A missing one has no branches to look up, whatever the config says.
        if !project::exists(Path::new(path)) {
            return None;
        }
        Some((*path, ForgeOf::find(config, path)?))
    };
    parallel::map(paths, find).into_iter().flatten().collect()
}

/// A repository with its host, as the config names it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct Location {
    pub host: String,
    pub repository: Repository,
}

impl TryFrom<String> for Location {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let url = format!("https://{text}");
        let (host, repository) =
            parse(&url).ok_or("a forge is a repository such as \"github.com/owner/name\"")?;
        Ok(Self {
            host: host.to_owned(),
            repository,
        })
    }
}

/// A repository of a Forge, written `owner/name`.
#[derive(Clone, Debug, PartialEq)]
pub struct Repository {
    pub owner: String,
    pub name: String,
}

impl Repository {
    /// GitHub ignores the case.
    pub fn is(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.name.eq_ignore_ascii_case(&other.name)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let is_part = |part: &str| !part.is_empty() && !part.contains(char::is_whitespace);
        let (owner, name) = text.split_once('/')?;
        let is_valid = is_part(owner) && is_part(name) && !name.contains('/');
        is_valid.then(|| Self {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }
}

impl Display for Repository {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// The repository on this host the Project's `origin` points to.
pub fn repository(project: &str, host: &str) -> Option<Repository> {
    let url = project::origin(project)?;
    let (found, repository) = parse(&url)?;
    found.eq_ignore_ascii_case(host).then_some(repository)
}

/// The host with the PRs of the Project at this path, if moira knows no Forge there. None
/// without a remote on another machine.
pub fn unknown_host(config: &Config, path: &str) -> Option<String> {
    let url = project::origin(path);
    let host = match config.chosen_forge(path) {
        Some(chosen) => chosen.host.as_str(),
        None => split(url.as_deref()?)?.0,
    };
    // The URL can also be the path of a folder.
    let is_host = !host.is_empty() && !host.contains('/');
    (is_host && config.forge_access(host).is_none()).then(|| host.to_owned())
}

/// The host and repository in the URL of a remote.
fn parse(url: &str) -> Option<(&str, Repository)> {
    let (host, path) = split(url)?;
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    Some((host, Repository::parse(path)?))
}

/// The host and path in the URL of a remote.
fn split(url: &str) -> Option<(&str, &str)> {
    let (host, path) = match url.split_once("://") {
        Some((_, rest)) => {
            let (host, path) = rest.split_once('/')?;
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            (host.split(':').next()?, path)
        }
        // The short form of ssh, such as `git@github.com:owner/name.git`.
        None => {
            let (host, path) = url.split_once(':')?;
            (host.rsplit_once('@').map_or(host, |(_, host)| host), path)
        }
    };
    // Where GitHub takes ssh on the port of https.
    let host = match host {
        "ssh.github.com" => "github.com",
        host => host,
    };
    Some((host, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_names_its_host_and_repository() {
        for (url, found) in [
            ("https://github.com/acme/shop.git", Some("github.com")),
            ("https://github.com/acme/shop", Some("github.com")),
            ("https://github.com/acme/shop/", Some("github.com")),
            ("https://me:secret@github.com/acme/shop", Some("github.com")),
            ("git@github.com:acme/shop.git", Some("github.com")),
            ("github.com:acme/shop", Some("github.com")),
            ("ssh://git@github.com/acme/shop.git", Some("github.com")),
            (
                "ssh://git@ssh.github.com:443/acme/shop.git",
                Some("github.com"),
            ),
            (
                "https://git.example.com:8443/acme/shop",
                Some("git.example.com"),
            ),
            ("https://github.com/acme", None),
            ("https://github.com/acme/shop/more", None),
            ("/srv/git/acme/shop.git", None),
            ("../shop", None),
            ("", None),
        ] {
            let repository = || Repository {
                owner: "acme".to_owned(),
                name: "shop".to_owned(),
            };
            let expected = found.map(|host| (host, repository()));
            assert_eq!(parse(url), expected, "{url}");
        }
    }
}

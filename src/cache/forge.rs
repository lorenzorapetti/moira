//! What the cache has of a Forge: the PRs of the Worktrees' branches.

use std::collections::BTreeMap;
use std::fs::File;

use serde::{Deserialize, Serialize};

use crate::cache::{NetworkFile, Role, is_newer};
use crate::clock::{self, Time};
use crate::error::Error;
use crate::forge::{ForgeOf, PullRequest};

/// What was fetched from one Forge.
#[derive(Default, Deserialize, Serialize)]
pub struct ForgeSource {
    /// By the path of the Project's main worktree.
    projects: BTreeMap<String, FetchedPrs>,
}

/// What was fetched for one Project.
#[derive(Default, Deserialize, Serialize)]
pub struct FetchedPrs {
    repository: String,
    /// When the last refresh that got an answer began to ask.
    pub at: Option<Time>,
    /// What failed in the last refresh. It can be only some branches.
    pub error: Option<Error>,
    /// By branch.
    lookups: BTreeMap<String, Lookup>,
}

/// What the last refresh found out about one branch.
#[derive(Default, Deserialize, Serialize)]
pub struct Lookup {
    /// None if it has no PR. After a failure, it is what was known before.
    pub pr: Option<PullRequest>,
    /// Why the last refresh couldn't tell.
    pub error: Option<Error>,
}

/// How the refresh of one Project went.
pub struct PrRefresh<'a> {
    /// The path of its main worktree.
    pub project: &'a str,
    pub repository: String,
    /// When it began to ask the Forge.
    pub began: Time,
    /// By branch.
    pub lookups: Vec<(String, Result<Option<PullRequest>, Error>)>,
}

impl ForgeSource {
    /// What the cache has for a Project with this Forge.
    pub fn project(&self, path: &str, forge: &ForgeOf) -> Option<&FetchedPrs> {
        self.projects
            .get(path)
            .filter(|fetched| fetched.repository == forge.repository.to_string())
    }

    /// Adds what a refresh got for a Project, unless there is something newer.
    /// A PR it couldn't look up stays as it was.
    fn add(&mut self, refresh: PrRefresh, now: Time) {
        let PrRefresh {
            project: path,
            repository,
            began,
            lookups,
        } = refresh;
        let project = self.projects.entry(path.to_owned()).or_default();
        if project.repository != repository {
            *project = FetchedPrs {
                repository,
                ..FetchedPrs::default()
            };
        }
        if project.at.is_some_and(|at| is_newer(at, began, now)) {
            return;
        }
        let failures = lookups.iter().filter_map(|(_, found)| found.as_ref().err());
        project.error = Error::join(failures.cloned());
        if lookups.is_empty() || lookups.iter().any(|(_, found)| found.is_ok()) {
            project.at = Some(began);
        }
        let mut old = std::mem::take(&mut project.lookups);
        project.lookups = lookups
            .into_iter()
            .map(|(branch, found)| {
                let lookup = match found {
                    Ok(pr) => Lookup { pr, error: None },
                    Err(error) => Lookup {
                        pr: old.remove(&branch).and_then(|old| old.pr),
                        error: Some(error),
                    },
                };
                (branch, lookup)
            })
            .collect();
    }
}

impl FetchedPrs {
    /// None if no refresh asked for this branch yet.
    pub fn lookup(&self, branch: &str) -> Option<&Lookup> {
        self.lookups.get(branch)
    }
}

/// The file of one Forge.
pub struct ForgeFile(NetworkFile);

impl ForgeFile {
    pub fn of(forge: &ForgeOf) -> Self {
        let api = forge.access.api(forge.host);
        Self(NetworkFile::new(Role::Forge, forge.host, &api))
    }

    pub fn load(&self) -> ForgeSource {
        self.0.load()
    }

    pub fn lock_refresh(&self) -> Option<File> {
        self.0.lock_refresh()
    }

    /// Saves what a refresh got for one Project.
    pub fn save(&self, refresh: PrRefresh) {
        self.0
            .change(|source: &mut ForgeSource| source.add(refresh, clock::now()));
    }
}

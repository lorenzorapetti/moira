//! What the cache has of a Forge: the PRs of the Worktrees' branches.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::cache::standing::Standing;
use crate::cache::{LastRefresh, NetworkFile, is_newer};
use crate::clock::{self, Time};
use crate::error::Error;
use crate::forge::{ForgeOf, PrResult, PullRequest};

/// What was fetched from one Forge.
#[derive(Default, Deserialize, Serialize)]
pub struct ForgeSource {
    /// Kept for every kind of source alike.
    #[serde(skip)]
    pub standing: Standing,
    /// By the path of the Project's main worktree.
    projects: BTreeMap<String, FetchedPrs>,
}

/// What was fetched for one Project.
#[derive(Default, Deserialize, Serialize)]
pub struct FetchedPrs {
    repository: String,
    #[serde(flatten)]
    pub last: LastRefresh,
    /// By branch.
    lookups: BTreeMap<String, Lookup>,
}

/// What the last refresh found out about one branch.
#[derive(Default, Deserialize, Serialize)]
pub struct Lookup {
    /// None if it has no PR. After a failure, it is what was known before.
    pub pr: Option<PullRequest>,
    /// When that was fetched.
    #[serde(default)]
    pub at: Option<Time>,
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
    pub lookups: Vec<(String, PrResult)>,
}

impl ForgeSource {
    /// What the cache has for a Project with this Forge.
    pub fn project(&self, path: &str, forge: &ForgeOf) -> Option<&FetchedPrs> {
        self.projects
            .get(path)
            .filter(|fetched| fetched.repository == forge.repository.to_string())
    }

    /// The same to change it, new if the Project had no or another repository.
    fn project_mut(&mut self, path: &str, repository: String) -> &mut FetchedPrs {
        let project = self.projects.entry(path.to_owned()).or_default();
        if project.repository != repository {
            *project = FetchedPrs {
                repository,
                ..FetchedPrs::default()
            };
        }
        project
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
        let project = self.project_mut(path, repository);
        if project.last.at.is_some_and(|at| is_newer(at, began, now)) {
            return;
        }
        project.last.tried = Some(began);
        let failures = lookups.iter().filter_map(|(_, found)| found.as_ref().err());
        project.last.error = Error::join(failures.cloned());
        if lookups.is_empty() || lookups.iter().any(|(_, found)| found.is_ok()) {
            project.last.at = Some(began);
        }
        let mut old = std::mem::take(&mut project.lookups);
        project.lookups = lookups
            .into_iter()
            .map(|(branch, found)| {
                let lookup = match found {
                    Ok(pr) => Lookup {
                        pr,
                        at: Some(began),
                        error: None,
                    },
                    Err(error) => Lookup {
                        error: Some(error),
                        ..old.remove(&branch).unwrap_or_default()
                    },
                };
                (branch, lookup)
            })
            .collect();
    }
}

impl FetchedPrs {
    /// The PR of each branch the Forge answered about since this time.
    pub fn fresh(&self, since: Time) -> BTreeMap<String, Option<PullRequest>> {
        let lookups = self.lookups.iter();
        let fresh = lookups.filter(|(_, lookup)| lookup.at.is_some_and(|at| at >= since));
        fresh
            .map(|(branch, lookup)| (branch.clone(), lookup.pr.clone()))
            .collect()
    }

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
        Self(NetworkFile::new("forge", forge.host, &api))
    }

    pub fn load(&self) -> ForgeSource {
        let (standing, source) = self.0.load();
        ForgeSource { standing, ..source }
    }

    pub fn source_file(&self) -> &NetworkFile {
        &self.0
    }

    /// Saves only that moira tried to refresh a Project at this time.
    pub fn save_try(&self, project: &str, forge: &ForgeOf, at: Time) {
        self.0.change(|source: &mut ForgeSource| {
            let project = source.project_mut(project, forge.repository.to_string());
            project.last.tried = Some(at);
        });
    }

    /// Saves what a refresh got for one Project.
    pub fn save(&self, refresh: PrRefresh) {
        self.0
            .change(|source: &mut ForgeSource| source.add(refresh, clock::now()));
    }
}

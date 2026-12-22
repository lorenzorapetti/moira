//! Fetching the PRs of Worktrees from a Forge.

use crate::cache::SourceKind;
use crate::cache::forge::{ForgeFile, PrRefresh};
use crate::clock;
use crate::error::Error;
use crate::forge::github::Github;
use crate::forge::{ForgeOf, Head};
use crate::parallel;
use crate::refresh::{Context, Refreshed};

/// Looks up the PRs of these Projects, which all have this Forge, one Project
/// after the other. Each is saved as it arrives.
pub fn refresh(context: &Context, projects: &[(&str, ForgeOf)]) -> Refreshed {
    let source = &projects[0].1;
    let file = ForgeFile::of(source);
    let _lock = file.lock_refresh();
    // Only now, for the same reason as with a Tracker.
    let heads = read_heads(context, projects);
    // Without branches there is no need for a token.
    let mut github = None;
    let mut errors = Vec::new();
    for ((path, forge), heads) in projects.iter().zip(heads) {
        let heads = match heads {
            Some(Ok(heads)) => heads,
            Some(Err(error)) => {
                errors.push(error);
                continue;
            }
            None => continue,
        };
        let began = clock::now();
        let found = if heads.is_empty() {
            Vec::new()
        } else {
            match github.get_or_insert_with(|| Github::connect(source.host, source.access)) {
                Ok(github) => github.pull_requests(&forge.repository, &heads),
                Err(error) => heads.iter().map(|_| Err(error.clone())).collect(),
            }
        };
        errors.extend(
            found
                .iter()
                .filter_map(|found| found.as_ref().err().cloned()),
        );
        let branches = heads.into_iter().map(|head| head.branch);
        file.save(PrRefresh {
            project: path,
            repository: forge.repository.to_string(),
            began,
            lookups: branches.zip(found).collect(),
        });
    }
    Refreshed {
        name: source.host.to_owned(),
        kind: SourceKind::Forge(source.kind),
        error: Error::join(errors),
        warnings: Vec::new(),
    }
}

/// The branches of each Project's Worktrees, or why moira can't tell which it has.
/// None if the Project is gone.
fn read_heads(
    context: &Context,
    projects: &[(&str, ForgeOf)],
) -> Vec<Option<Result<Vec<Head>, Error>>> {
    parallel::map(projects, |(path, forge)| {
        let read = context.worktrees(path);
        if read.missing {
            return None;
        }
        if let Some(error) = read.failure.filter(|_| !read.old) {
            return Some(Err(error));
        }
        let worktrees = read.listing.worktrees.into_iter();
        let branches = worktrees.map(|worktree| worktree.branch).collect();
        Some(Ok(forge.heads(path, branches)))
    })
}

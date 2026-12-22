//! Fetching the PRs of Worktrees from a Forge.

use crate::cache::SourceKind;
use crate::cache::forge::{ForgeFile, PrRefresh};
use crate::cache::standing::Outcome;
use crate::clock;
use crate::error::Error;
use crate::forge::github::Github;
use crate::forge::{ForgeOf, Head};
use crate::parallel;
use crate::refresh::turn::Turn;
use crate::refresh::{Context, Refreshed};

/// Looks up the PRs of these Projects, which all have this Forge, one Project
/// after the other. Each is saved as it arrives. None if there is nothing to do.
pub fn refresh(context: &Context, projects: &[(&str, ForgeOf)]) -> Option<Refreshed> {
    let source = &projects[0].1;
    let kind = SourceKind::Forge(source.kind);
    let report = |error| Refreshed {
        name: source.host.to_owned(),
        kind,
        error,
        warnings: Vec::new(),
        lacks_token: false,
    };
    if context.trigger.leaves_out(source.host, kind) {
        return None;
    }
    let file = ForgeFile::of(source);
    let turn = match Turn::take(context.trigger, file.source_file(), kind.name()) {
        Ok(turn) => turn?,
        Err(error) => return Some(report(Some(error))),
    };
    let cached = file.load();
    let last = |path, forge| Some(&cached.project(path, forge)?.last);
    let mut projects: Vec<&(&str, ForgeOf)> = projects.iter().collect();
    turn.choose(&mut projects, |(path, forge)| last(path, forge));
    if projects.is_empty() {
        return None;
    }
    // Only now, for the same reason as with a Tracker.
    let heads = read_heads(context, &projects);
    // Without branches there is no need for a token.
    let mut github = None;
    let mut has_answered = false;
    let mut lacks_token = false;
    let mut errors = Vec::new();
    for ((path, forge), heads) in projects.into_iter().zip(heads) {
        let began = clock::now();
        let heads = match heads {
            Some(Ok(heads)) => heads,
            Some(Err(error)) => {
                errors.push(error);
                file.save_try(path, forge, began);
                continue;
            }
            None => {
                file.save_try(path, forge, began);
                continue;
            }
        };
        let fetched = cached.project(path, forge);
        let mut branches = heads.iter().map(|head| &head.branch);
        if turn.was_done(fetched.map(|fetched| &fetched.last))
            && branches.all(|branch| fetched.is_some_and(|prs| prs.lookup(branch).is_some()))
        {
            continue;
        }
        let found = if heads.is_empty() {
            Vec::new()
        } else if let Some(error) = &turn.refusal {
            errors.push(error.clone());
            continue;
        } else {
            let connect = || Github::connect(source.host, source.access, turn.limit);
            match github.get_or_insert_with(connect) {
                Ok(github) => github.pull_requests(&forge.repository, &heads),
                // Without a token it doesn't connect.
                Err(error) if !context.trigger.saves_missing_token() => {
                    lacks_token = true;
                    errors.push(error.clone());
                    continue;
                }
                Err(error) => heads.iter().map(|_| Err(error.clone())).collect(),
            }
        };
        has_answered |= found.iter().any(Result::is_ok);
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
    // Without a token GitHub wasn't asked.
    let outcome = github.and_then(Result::ok).map(|github| Outcome {
        failure: github
            .failure()
            .filter(|error| turn.is_trouble(error, has_answered))
            .cloned(),
        has_answered,
        budget: github.budget(),
    });
    turn.end(outcome.as_ref());
    Some(Refreshed {
        lacks_token,
        ..report(Error::join(errors))
    })
}

/// The branches of each Project's Worktrees, or why moira can't tell which it has.
/// None if the Project is gone.
fn read_heads(
    context: &Context,
    projects: &[&(&str, ForgeOf)],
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

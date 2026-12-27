//! The Worktrees of a Project: live from `wt`, or else from the cache.

use std::path::Path;

use crate::cache;
use crate::error::Error;
use crate::project;
use crate::wt::{Listing, Wt};

/// What `wt` or else the cache says about a Project.
#[derive(Default)]
pub struct Worktrees {
    pub listing: Listing,
    /// The Project's path is gone.
    pub missing: bool,
    /// The listing is from the cache, because `wt` failed or wasn't asked.
    pub old: bool,
    /// Why `wt` failed.
    pub failure: Option<Error>,
}

/// Lists the Worktrees of the Project at this path, which can be missing, as last seen.
pub fn read_cached(path: &str) -> Worktrees {
    if !project::exists(Path::new(path)) {
        return missing();
    }
    let cached = cache::load_listing(path);
    Worktrees {
        old: cached.is_some(),
        listing: cached.unwrap_or_default(),
        ..Worktrees::default()
    }
}

fn missing() -> Worktrees {
    Worktrees {
        missing: true,
        ..Worktrees::default()
    }
}

/// Lists the Worktrees of the Project at this path, which can be missing.
pub fn read(wt: &Result<Wt, Error>, path: &str) -> Worktrees {
    if !project::exists(Path::new(path)) {
        return missing();
    }
    match wt
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|wt| wt.list(path))
    {
        Ok(listing) => {
            cache::save_listing(path, &listing);
            Worktrees {
                listing,
                ..Worktrees::default()
            }
        }
        Err(error) => Worktrees {
            failure: Some(error),
            ..read_cached(path)
        },
    }
}

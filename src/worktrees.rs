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
    /// The listing is from the cache, because `wt` failed.
    pub old: bool,
    /// Why `wt` failed.
    pub failure: Option<Error>,
}

/// The same only from the cache, which doesn't have to be old: whoever listed them last
/// saved them there.
pub fn read_cached(path: &str) -> Worktrees {
    let missing = !project::exists(Path::new(path));
    let listing = (!missing).then(|| cache::load_listing(path)).flatten();
    Worktrees {
        listing: listing.unwrap_or_default(),
        missing,
        ..Worktrees::default()
    }
}

/// Lists the Worktrees of the Project at this path, which can be missing.
pub fn read(wt: &Result<Wt, Error>, path: &str) -> Worktrees {
    if !project::exists(Path::new(path)) {
        return Worktrees {
            missing: true,
            ..Worktrees::default()
        };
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
        Err(error) => {
            let cached = cache::load_listing(path);
            Worktrees {
                old: cached.is_some(),
                listing: cached.unwrap_or_default(),
                failure: Some(error),
                ..Worktrees::default()
            }
        }
    }
}

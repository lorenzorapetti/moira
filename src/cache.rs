//! The cache: copies of what other tools said, always safe to delete.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process;

use serde::{Deserialize, Serialize};

use crate::wt::Listing;
use crate::xdg;

/// Each version has its own folder, so versions never read each other's files.
const VERSION: &str = "v1";

#[derive(Deserialize)]
struct Entry {
    project: String,
    listing: Listing,
}

#[derive(Serialize)]
struct NewEntry<'a> {
    project: &'a str,
    listing: &'a Listing,
}

/// The last good `wt list` of a Project. A damaged file counts as missing.
pub fn load_listing(project: &str) -> Option<Listing> {
    let bytes = fs::read(listing_file(project)?).ok()?;
    let entry: Entry = serde_json::from_slice(&bytes).ok()?;
    (entry.project == project).then_some(entry.listing)
}

/// Saves the `wt list` of a Project. A failure is only worth a warning.
pub fn save_listing(project: &str, listing: &Listing) {
    let Some(file) = listing_file(project) else {
        return;
    };
    if let Err(error) = replace(&file, &NewEntry { project, listing }) {
        eprintln!("warning: can't cache {}: {error}", file.display());
    }
}

/// Replaces the file in one step and without a lock: the last writer wins.
fn replace(file: &PathBuf, entry: &NewEntry) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let temporary = file.with_extension(format!("{}.tmp", process::id()));
    fs::write(&temporary, serde_json::to_vec(entry)?)?;
    fs::rename(temporary, file)
}

fn listing_file(project: &str) -> Option<PathBuf> {
    let name = format!("{:016x}.json", hash(project));
    Some(xdg::cache_dir()?.join(VERSION).join("wt-list").join(name))
}

/// FNV-1a, because the standard library's hash can change between Rust
/// versions. A whole path can be too long for a file name.
fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

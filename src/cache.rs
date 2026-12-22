//! The cache: copies of what other tools said, always safe to delete.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::{self, Time};
use crate::config::{BaseUrl, Text, TrackerOf};
use crate::error::Error;
use crate::tracker::Issue;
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
fn replace(file: &Path, entry: &impl Serialize) -> io::Result<()> {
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

/// What the cache has of one network source: a Tracker account.
#[derive(Default, Deserialize, Serialize)]
pub struct Source {
    /// The account's name and server. A file about another one counts as missing.
    identity: (String, String),
    /// What its adapter remembers.
    pub facts: Option<Value>,
    /// By the path of the Project's main worktree.
    projects: BTreeMap<String, Fetched>,
    /// By key. Projects can share an Issue.
    issues: BTreeMap<String, Dated>,
}

/// What was fetched for one Project.
#[derive(Default, Deserialize, Serialize)]
pub struct Fetched {
    scope: Vec<Text>,
    /// When the last refresh that worked began.
    pub at: Option<Time>,
    /// Why the last refresh failed, if it did.
    pub error: Option<Error>,
    /// The keys of my Issues, in the Tracker's order.
    pub mine: Vec<String>,
    /// The keys of the Issues of its Worktrees that aren't among mine.
    others: Vec<String>,
}

/// An Issue, or why it can't be read, as it was at this time.
#[derive(Deserialize, Serialize)]
struct Dated {
    at: Time,
    issue: Result<Issue, Error>,
}

/// What a refresh found for one Project.
pub struct Found {
    pub mine: Vec<Issue>,
    /// The other Issues of its Worktrees, by the key moira asked for.
    pub others: Vec<(String, Result<Issue, Error>)>,
}

impl Source {
    /// What the cache has for a Project with this scope.
    pub fn project(&self, path: &str, scope: &[Text]) -> Option<&Fetched> {
        self.projects
            .get(path)
            .filter(|fetched| fetched.scope == scope)
    }

    pub fn issue(&self, key: &str) -> Option<&Result<Issue, Error>> {
        self.issues.get(key).map(|dated| &dated.issue)
    }

    /// Adds what a refresh that began at `began` got for a Project. Whatever is
    /// newer than that stays, such as the result of a Start in the meantime.
    fn add(
        &mut self,
        path: &str,
        scope: &[Text],
        began: Time,
        result: Result<Found, Error>,
        now: Time,
    ) {
        // A time in the future comes from a clock that was wrong.
        let is_newer = |at: Time| began < at && at <= now;
        let project = self.projects.entry(path.to_owned()).or_default();
        if project.scope != scope {
            *project = Fetched {
                scope: scope.to_vec(),
                ..Fetched::default()
            };
        }
        if project.at.is_some_and(is_newer) {
            return;
        }
        let Found { mine, others } = match result {
            Ok(found) => found,
            Err(error) => {
                project.error = Some(error);
                return;
            }
        };
        project.at = Some(began);
        project.error = None;
        project.mine = mine.iter().map(|issue| issue.key.clone()).collect();
        project.others = others.iter().map(|(key, _)| key.clone()).collect();
        let mine = mine.into_iter().map(|issue| (issue.key.clone(), Ok(issue)));
        for (key, issue) in mine.chain(others) {
            if !self.issues.get(&key).is_some_and(|old| is_newer(old.at)) {
                self.issues.insert(key, Dated { at: began, issue });
            }
        }
        // The rest belongs to no Project any more.
        let projects = self.projects.values();
        let used: BTreeSet<&String> = projects
            .flat_map(|project| project.mine.iter().chain(&project.others))
            .collect();
        self.issues
            .retain(|key, issue| used.contains(key) || is_newer(issue.at));
    }
}

/// The file of one network source, with its two locks.
pub struct SourceFile {
    /// Without its extension. None if there is no place for a cache.
    path: Option<PathBuf>,
    identity: (String, String),
}

impl SourceFile {
    pub fn of(tracker: &TrackerOf) -> Self {
        let name = tracker.name.as_str();
        let url = tracker.account.base_url.as_ref();
        let file = format!("tracker-{:016x}", hash(name));
        Self {
            path: xdg::cache_dir().map(|dir| dir.join(VERSION).join("sources").join(file)),
            identity: (name.to_owned(), url.map_or("", BaseUrl::as_str).to_owned()),
        }
    }

    /// A damaged file counts as missing. Takes no lock: writers replace the
    /// file in one step.
    pub fn load(&self) -> Source {
        let read = || {
            let bytes = fs::read(self.path.as_ref()?.with_extension("json")).ok()?;
            let source: Source = serde_json::from_slice(&bytes).ok()?;
            (source.identity == self.identity).then_some(source)
        };
        read().unwrap_or_else(|| Source {
            identity: self.identity.clone(),
            ..Source::default()
        })
    }

    /// Waits until no other process refreshes this source. Hold the lock for
    /// the whole fetch. Without a lock file it goes on: saving will warn.
    pub fn lock_refresh(&self) -> Option<File> {
        self.lock("refresh.lock")?.ok()
    }

    /// Saves what a refresh got for one Project. A failure is only worth a
    /// warning.
    pub fn save(
        &self,
        project: &str,
        scope: &[Text],
        began: Time,
        result: Result<Found, Error>,
        facts: Option<Value>,
    ) {
        let Some(path) = &self.path else {
            return;
        };
        let file = path.with_extension("json");
        let save = || {
            // Only for this moment, unlike the other lock.
            let _lock = self.lock("write.lock").transpose()?;
            let mut source = self.load();
            source.facts = facts.or(source.facts);
            source.add(project, scope, began, result, clock::now());
            replace(&file, &source)
        };
        if let Err(error) = save() {
            eprintln!("warning: can't cache {}: {error}", file.display());
        }
    }

    /// The lock ends when the file is dropped or the process dies.
    fn lock(&self, extension: &str) -> Option<io::Result<File>> {
        let file = self.path.as_ref()?.with_extension(extension);
        let lock = || {
            if let Some(folder) = file.parent() {
                fs::create_dir_all(folder)?;
            }
            let lock = File::options().create(true).append(true).open(&file)?;
            lock.lock()?;
            Ok(lock)
        };
        Some(lock())
    }
}

/// FNV-1a, because the standard library's hash can change between Rust
/// versions. A whole path can be too long for a file name.
fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StateKind;
    use crate::error::Kind;

    const PROJECT: &str = "/moira";

    fn issue(key: &str, state: &str) -> Issue {
        Issue {
            key: key.to_owned(),
            title: String::new(),
            url: String::new(),
            state: state.to_owned(),
            native_kind: StateKind::Open,
        }
    }

    fn found(mine: &[Issue]) -> Result<Found, Error> {
        Ok(Found {
            mine: mine.to_vec(),
            others: Vec::new(),
        })
    }

    fn state<'a>(source: &'a Source, key: &str) -> Option<&'a str> {
        let issue = source.issue(key)?.as_ref().unwrap();
        Some(&issue.state)
    }

    #[test]
    fn an_older_refresh_does_not_overwrite_a_newer_one() {
        let mut source = Source::default();
        source.add(PROJECT, &[], 200, found(&[issue("A-1", "new")]), 300);

        source.add(PROJECT, &[], 100, found(&[issue("A-1", "old")]), 300);
        let failure = Err(Error::new(Kind::Unavailable, "down"));
        source.add(PROJECT, &[], 100, failure, 300);

        assert_eq!(state(&source, "A-1"), Some("new"));
        let project = source.project(PROJECT, &[]).unwrap();
        assert_eq!(project.at, Some(200));
        assert!(project.error.is_none());
    }

    /// Two Projects can share an Issue, so its own time counts and not only
    /// its Project's.
    #[test]
    fn an_issue_updated_since_the_refresh_began_stays() {
        let mut source = Source::default();
        source.add("/other", &[], 200, found(&[issue("A-1", "new")]), 300);

        let both = [issue("A-1", "old"), issue("A-2", "old")];
        source.add(PROJECT, &[], 100, found(&both), 300);

        assert_eq!(state(&source, "A-1"), Some("new"));
        assert_eq!(state(&source, "A-2"), Some("old"));
    }

    #[test]
    fn a_time_in_the_future_is_overwritten() {
        let mut source = Source::default();
        source.add(
            PROJECT,
            &[],
            900,
            found(&[issue("A-1", "wrong clock")]),
            900,
        );

        source.add(PROJECT, &[], 100, found(&[issue("A-1", "right")]), 200);

        assert_eq!(state(&source, "A-1"), Some("right"));
    }

    #[test]
    fn issues_no_project_has_any_more_are_dropped() {
        let mut source = Source::default();
        source.add(PROJECT, &[], 100, found(&[issue("A-1", "")]), 100);
        source.add("/other", &[], 100, found(&[issue("A-2", "")]), 100);

        source.add(PROJECT, &[], 200, found(&[]), 200);

        assert_eq!(state(&source, "A-1"), None);
        assert_eq!(state(&source, "A-2"), Some(""));
    }
}

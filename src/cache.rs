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
use crate::error::{Error, Kind};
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

/// Saves the `wt list` of a Project, without a lock: the last writer wins. A
/// failure is only worth a warning.
pub fn save_listing(project: &str, listing: &Listing) {
    let Some(file) = listing_file(project) else {
        return;
    };
    if let Err(error) = replace(&file, &NewEntry { project, listing }) {
        eprintln!("warning: can't cache {}: {error}", file.display());
    }
}

/// Replaces the file in one step, so that readers need no lock.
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

/// Which Tracker account a file is about.
#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
struct Identity {
    account: String,
    base_url: String,
}

/// What the cache has of one network source: a Tracker account.
#[derive(Default, Deserialize, Serialize)]
pub struct Source {
    /// A file about another account or server counts as missing.
    identity: Identity,
    /// What its adapter remembers.
    pub facts: Option<Value>,
    /// By the path of the Project's main worktree.
    projects: BTreeMap<String, Fetched>,
    /// By the ID of `issue_id`. Projects can share an Issue.
    issues: BTreeMap<String, Dated>,
}

/// What was fetched for one Project.
#[derive(Default, Deserialize, Serialize)]
pub struct Fetched {
    scope: Vec<Text>,
    /// When the last refresh that got my Issues began to ask for them.
    pub at: Option<Time>,
    /// What failed in the last refresh. It can be only some Issues of Worktrees.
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

/// How the refresh of one Project went.
pub struct Refresh<'a> {
    /// The path of its main worktree.
    pub project: &'a str,
    pub scope: &'a [Text],
    /// When it began to ask the source.
    pub began: Time,
    pub result: Result<Found, Error>,
}

/// What a refresh found for one Project.
pub struct Found {
    pub mine: Vec<Issue>,
    /// The other Issues of its Worktrees, by the key moira asked for.
    pub others: Vec<(String, Result<Issue, Error>)>,
}

/// What tells an Issue apart from all others of its account. A key such as `#42`
/// needs its repository for that.
fn issue_id(scope: &[Text], key: &str) -> String {
    match scope {
        [repository] if key.starts_with('#') => format!("{}{key}", repository.as_str()),
        _ => key.to_owned(),
    }
}

impl Found {
    /// Why some of the other Issues couldn't be read. One the Tracker doesn't
    /// have is no failure, since a guess can be wrong.
    pub fn failure(&self) -> Option<Error> {
        let mut failures: Vec<(&Error, Vec<&str>)> = Vec::new();
        for (key, issue) in &self.others {
            let Err(error) = issue else { continue };
            if error.kind == Kind::NotFound {
                continue;
            }
            let mut known = failures.iter_mut();
            match known.find(|(known, _)| known.message == error.message) {
                Some((_, keys)) => keys.push(key),
                None => failures.push((error, vec![key])),
            }
        }
        Error::join(failures.into_iter().map(|(error, keys)| {
            let message = format!("{}: {}", keys.join(", "), error.message);
            Error::new(error.kind, message)
        }))
    }
}

impl Source {
    /// What the cache has for a Project with this scope.
    pub fn project(&self, path: &str, scope: &[Text]) -> Option<&Fetched> {
        self.projects
            .get(path)
            .filter(|fetched| fetched.scope == scope)
    }

    /// The Issue with this key in a Project with this scope.
    pub fn issue(&self, scope: &[Text], key: &str) -> Option<&Result<Issue, Error>> {
        let dated = self.issues.get(&issue_id(scope, key));
        dated.map(|dated| &dated.issue)
    }

    /// Adds what a refresh got for a Project. Whatever is newer than its
    /// beginning stays, such as the result of a Start in the meantime. So does an
    /// Issue it couldn't read.
    fn add(&mut self, refresh: Refresh, now: Time) {
        let Refresh {
            project: path,
            scope,
            began,
            result,
        } = refresh;
        let is_newer = |at| is_newer(at, began, now);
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
        let found = match result {
            Ok(found) => found,
            Err(error) => {
                project.error = Some(error);
                return;
            }
        };
        project.at = Some(began);
        project.error = found.failure();
        let Found { mine, others } = found;
        project.mine = mine.iter().map(|issue| issue.key.clone()).collect();
        project.others = others.iter().map(|(key, _)| key.clone()).collect();
        let mine = mine.into_iter().map(|issue| (issue.key.clone(), Ok(issue)));
        for (key, issue) in mine.chain(others) {
            self.put(issue_id(scope, &key), began, issue, now);
        }
        // The rest belongs to no Project any more.
        let projects = self.projects.values();
        let used: BTreeSet<String> = projects
            .flat_map(|project| {
                let keys = project.mine.iter().chain(&project.others);
                keys.map(|key| issue_id(&project.scope, key))
            })
            .collect();
        self.issues
            .retain(|id, issue| used.contains(id) || is_newer(issue.at));
    }

    /// Replaces an Issue with what moira began to ask for at this time, unless
    /// it couldn't read it or has a newer one.
    fn put(&mut self, id: String, began: Time, issue: Result<Issue, Error>, now: Time) {
        let unread = matches!(&issue, Err(error) if error.kind != Kind::NotFound);
        let old = self.issues.get(&id);
        if !unread && !old.is_some_and(|old| is_newer(old.at, began, now)) {
            self.issues.insert(id, Dated { at: began, issue });
        }
    }
}

/// Whether something is from after `began`. A time in the future comes from a
/// clock that was wrong.
fn is_newer(at: Time, began: Time, now: Time) -> bool {
    began < at && at <= now
}

/// The file of one network source, with its two locks.
pub struct SourceFile {
    /// Without its extension. None if there is no place for a cache.
    path: Option<PathBuf>,
    identity: Identity,
    /// Of the Project it was opened for.
    scope: Vec<Text>,
}

impl SourceFile {
    pub fn of(tracker: &TrackerOf) -> Self {
        let name = tracker.name.as_str();
        let url = tracker.account.base_url.as_ref();
        let file = format!("tracker-{:016x}", hash(name));
        Self {
            path: xdg::cache_dir().map(|dir| dir.join(VERSION).join("sources").join(file)),
            identity: Identity {
                account: name.to_owned(),
                base_url: url.map_or("", BaseUrl::as_str).to_owned(),
            },
            scope: tracker.scope.to_vec(),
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

    /// Saves what a refresh got for one Project.
    pub fn save(&self, refresh: Refresh, facts: Option<Value>) {
        self.change(facts, |source| source.add(refresh, clock::now()));
    }

    /// Saves one Issue, or why it can't be read, as moira began to ask for it
    /// at this time.
    pub fn save_issue(&self, key: &str, began: Time, issue: Result<Issue, Error>, facts: Value) {
        self.change(Some(facts), |source| {
            source.put(issue_id(&self.scope, key), began, issue, clock::now());
        });
    }

    /// Applies one change to the newest file. A failure is only worth a warning.
    fn change(&self, facts: Option<Value>, change: impl FnOnce(&mut Source)) {
        let Some(path) = &self.path else {
            return;
        };
        let file = path.with_extension("json");
        let save = || {
            // Only for this moment, unlike the other lock.
            let _lock = self.lock("write.lock").transpose()?;
            let mut source = self.load();
            source.facts = facts.or(source.facts);
            change(&mut source);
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

    /// The refresh of a Project without a scope.
    fn refresh(project: &str, began: Time, result: Result<Found, Error>) -> Refresh<'_> {
        Refresh {
            project,
            scope: &[],
            began,
            result,
        }
    }

    fn state<'a>(source: &'a Source, key: &str) -> Option<&'a str> {
        let issue = source.issue(&[], key)?.as_ref().unwrap();
        Some(&issue.state)
    }

    #[test]
    fn an_older_refresh_does_not_overwrite_a_newer_one() {
        let mut source = Source::default();
        source.add(refresh(PROJECT, 200, found(&[issue("A-1", "new")])), 300);

        source.add(refresh(PROJECT, 100, found(&[issue("A-1", "old")])), 300);
        let failure = Err(Error::new(Kind::Unavailable, "down"));
        source.add(refresh(PROJECT, 100, failure), 300);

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
        source.add(refresh("/other", 200, found(&[issue("A-1", "new")])), 300);

        let both = [issue("A-1", "old"), issue("A-2", "old")];
        source.add(refresh(PROJECT, 100, found(&both)), 300);

        assert_eq!(state(&source, "A-1"), Some("new"));
        assert_eq!(state(&source, "A-2"), Some("old"));
    }

    #[test]
    fn a_time_in_the_future_is_overwritten() {
        let mut source = Source::default();
        let wrong = found(&[issue("A-1", "wrong clock")]);
        source.add(refresh(PROJECT, 900, wrong), 900);

        source.add(refresh(PROJECT, 100, found(&[issue("A-1", "right")])), 200);

        assert_eq!(state(&source, "A-1"), Some("right"));
    }

    #[test]
    fn issues_no_project_has_any_more_are_dropped() {
        let mut source = Source::default();
        source.add(refresh(PROJECT, 100, found(&[issue("A-1", "")])), 100);
        source.add(refresh("/other", 100, found(&[issue("A-2", "")])), 100);

        source.add(refresh(PROJECT, 200, found(&[])), 200);

        assert_eq!(state(&source, "A-1"), None);
        assert_eq!(state(&source, "A-2"), Some(""));
    }
}

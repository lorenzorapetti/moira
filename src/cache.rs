//! The cache: copies of what other tools said, and which tabs the user used last.
//! Always safe to delete.

pub mod forge;
pub mod standing;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::cache::standing::{Outcome, Standing};
use crate::clock::{self, Time};
use crate::config::{BaseUrl, Text, TrackerKind, TrackerOf};
use crate::error::{Error, Kind};
use crate::forge::ForgeKind;
use crate::lock;
use crate::tracker::Issue;
use crate::wt::Listing;
use crate::xdg;

/// Each version has its own folder, so versions never read each other's files.
const VERSION: &str = "v1";
/// How often a refresh looks whether another one is over.
const LOCK_RETRY: Duration = Duration::from_millis(50);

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
    if let Err(message) = replace(&file, &NewEntry { project, listing }) {
        eprintln!("warning: {message}");
    }
}

/// The Rex windows used last, the latest first. Most of them are no Tabs: only the
/// state knows whose Tab one is. A damaged file counts as missing.
pub fn load_used_windows() -> Vec<String> {
    let load = || serde_json::from_slice(&fs::read(used_windows_file()?).ok()?).ok();
    load().unwrap_or_default()
}

/// Saves the windows used last. Only the daemon does, so it needs no lock. The error
/// is the message for a warning.
pub fn save_used_windows(windows: &[String]) -> Result<(), String> {
    used_windows_file().map_or(Ok(()), |file| replace(&file, &windows))
}

fn used_windows_file() -> Option<PathBuf> {
    Some(xdg::cache_dir()?.join(VERSION).join("used-windows.json"))
}

/// Replaces the file in one step, so that readers need no lock. The error is the
/// message for a warning.
fn replace(file: &Path, entry: &impl Serialize) -> Result<(), String> {
    try_replace(file, entry).map_err(|error| cant_cache(file, &error))
}

fn cant_cache(file: &Path, error: &io::Error) -> String {
    format!("can't cache {}: {error}", file.display())
}

fn try_replace(file: &Path, entry: &impl Serialize) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    // Two threads can save the same listing at once.
    static WRITES: AtomicU32 = AtomicU32::new(0);
    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    let temporary = file.with_extension(format!("{}-{write}.tmp", process::id()));
    let bytes = serde_json::to_vec(entry)?;
    let replaced = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, file));
    if replaced.is_err() {
        // It may not even be there.
        let _ = fs::remove_file(&temporary);
    }
    replaced
}

fn listing_file(project: &str) -> Option<PathBuf> {
    let name = format!("{:016x}.json", hash(project));
    Some(xdg::cache_dir()?.join(VERSION).join("wt-list").join(name))
}

/// Which network source it is. For people it is `lab (Orbit)`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct SourceId {
    /// The name of the account, or the host of the Forge.
    pub name: String,
    #[serde(flatten)]
    pub kind: SourceKind,
}

impl SourceId {
    pub fn tracker(account: &Text, kind: TrackerKind) -> Self {
        Self {
            name: account.as_str().to_owned(),
            kind: SourceKind::Tracker(kind),
        }
    }

    pub fn forge(host: &str, kind: ForgeKind) -> Self {
        Self {
            name: host.to_owned(),
            kind: SourceKind::Forge(kind),
        }
    }
}

impl Display for SourceId {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "{} ({})", self.name, self.kind.name())
    }
}

/// What a network source is, as `role` and `kind` in JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "role", content = "kind", rename_all = "snake_case")]
pub enum SourceKind {
    Tracker(TrackerKind),
    Forge(ForgeKind),
}

impl SourceKind {
    /// Its name for people.
    pub fn name(self) -> &'static str {
        match self {
            Self::Tracker(kind) => kind.name(),
            Self::Forge(ForgeKind::Github) => "GitHub",
        }
    }
}

/// Which Tracker account or Forge a file is about.
#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Identity {
    /// The name of the account, or the host.
    account: String,
    base_url: String,
}

/// A file of a network source.
#[derive(Deserialize, Serialize)]
struct Identified<T> {
    /// A file about another account or server counts as missing.
    identity: Identity,
    #[serde(default)]
    standing: Standing,
    #[serde(flatten)]
    content: T,
}

/// What the cache has of one Tracker account.
#[derive(Default, Deserialize, Serialize)]
pub struct TrackerSource {
    /// Kept for every kind of source alike.
    #[serde(skip)]
    pub standing: Standing,
    /// What its adapter remembers.
    pub facts: Option<Value>,
    /// By the path of the Project's main worktree.
    projects: BTreeMap<String, Fetched>,
    /// By the ID of `issue_id`. Projects can share an Issue.
    issues: BTreeMap<String, Dated>,
}

/// How the last refresh of one Project went.
#[derive(Clone, Default, Deserialize, Serialize)]
pub struct LastRefresh {
    /// When the last one that got an answer began to ask. For a Tracker, only my
    /// Issues count.
    pub at: Option<Time>,
    /// When the last one began, whatever came of it.
    pub tried: Option<Time>,
    /// What failed in the last one. It can be only a part.
    pub error: Option<Error>,
}

impl LastRefresh {
    /// Whether it failed to fetch something that was last fetched at this time, if ever.
    pub fn has_missed(&self, fetched: Option<Time>) -> bool {
        self.error.is_some() && fetched.is_none_or(|at| self.tried.is_none_or(|tried| at < tried))
    }

    /// Notes what came of a refresh that began at this time.
    fn note(&mut self, began: Time, result: &Result<Found, Error>) {
        self.tried = Some(began);
        self.error = match result {
            Ok(found) => {
                self.at = Some(began);
                found.failure()
            }
            Err(error) => Some(error.clone()),
        };
    }
}

/// What was fetched for one Project.
#[derive(Default, Deserialize, Serialize)]
pub struct Fetched {
    scope: Vec<Text>,
    #[serde(flatten)]
    pub last: LastRefresh,
    /// The keys of my Issues, in the Tracker's order.
    pub mine: Vec<String>,
    /// The keys of the Issues of its Worktrees that aren't among mine.
    others: Vec<String>,
    /// Everybody's Issues, which are only fetched while the dashboard shows them.
    #[serde(default)]
    pub every_issue: EveryIssue,
}

/// Everybody's Issues of one Project that aren't done or cancelled.
#[derive(Default, Deserialize, Serialize)]
pub struct EveryIssue {
    #[serde(flatten)]
    pub last: LastRefresh,
    /// Their keys, in the Tracker's order.
    pub keys: Vec<String>,
}

/// An Issue, or why it can't be read, as it was at this time.
#[derive(Deserialize, Serialize)]
struct Dated {
    at: Time,
    issue: Result<Issue, Error>,
}

/// Which list of Issues a refresh asks a Tracker for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueList {
    /// Mine, with the other Issues of the Worktrees.
    Mine,
    /// Everybody's, which the usual refresh leaves out.
    EveryIssue,
}

/// How the refresh of one Project went.
pub struct Refresh<'a> {
    /// The path of its main worktree.
    pub project: &'a str,
    pub scope: &'a [Text],
    pub list: IssueList,
    /// When it began to ask the source.
    pub began: Time,
    pub result: Result<Found, Error>,
}

/// What a refresh found for one Project.
pub struct Found {
    /// Those of the list it asked for.
    pub issues: Vec<Issue>,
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
    /// Why the account can't ask for anything else, if that turned out only after
    /// my Issues.
    pub fn failure_of_account(&self) -> Option<&Error> {
        let mut errors = self
            .others
            .iter()
            .filter_map(|(_, issue)| issue.as_ref().err());
        errors.find(|error| error.is_of_account())
    }

    /// Why the source can't be reached, if that turned out only after my Issues.
    /// One Issue can be what it fails on, but hardly all of several.
    pub fn outage(&self) -> Option<&Error> {
        let errors = self.others.iter().map(|(_, issue)| issue.as_ref().err());
        let mut errors = errors.map(|error| error.filter(|error| error.is_of_source()));
        let (first, _second) = (errors.next()??, errors.next()??);
        errors.all(|error| error.is_some()).then_some(first)
    }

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

impl Fetched {
    /// How the last refresh of this list went.
    pub fn last_of(&self, list: IssueList) -> &LastRefresh {
        match list {
            IssueList::Mine => &self.last,
            IssueList::EveryIssue => &self.every_issue.last,
        }
    }
}

impl TrackerSource {
    /// Whether the last refresh of a Project also asked for these Issues.
    pub fn has_asked_for(&self, path: &str, scope: &[Text], keys: &[String]) -> bool {
        self.project(path, scope).is_some_and(|fetched| {
            let mut keys = keys.iter();
            keys.all(|key| fetched.mine.contains(key) || fetched.others.contains(key))
        })
    }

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

    /// When what `issue` says was fetched.
    pub fn issue_fetched(&self, scope: &[Text], key: &str) -> Option<Time> {
        Some(self.issues.get(&issue_id(scope, key))?.at)
    }

    /// Adds what a refresh got for a Project. Whatever is newer than its
    /// beginning stays, such as the result of a Start in the meantime. So does an
    /// Issue it couldn't read.
    fn add(&mut self, refresh: Refresh, now: Time) {
        let Refresh {
            project: path,
            scope,
            list,
            began,
            result,
        } = refresh;
        let project = self.project_mut(path, scope);
        let (last, keys) = match list {
            IssueList::Mine => (&mut project.last, &mut project.mine),
            IssueList::EveryIssue => {
                let every = &mut project.every_issue;
                (&mut every.last, &mut every.keys)
            }
        };
        if last.at.is_some_and(|at| is_newer(at, began, now)) {
            return;
        }
        last.note(began, &result);
        let Ok(Found { issues, others }) = result else {
            return;
        };
        *keys = issues.iter().map(|issue| issue.key.clone()).collect();
        if list == IssueList::Mine {
            project.others = others.iter().map(|(key, _)| key.clone()).collect();
        }
        let issues = issues.into_iter();
        let issues = issues.map(|issue| (issue.key.clone(), Ok(issue)));
        for (key, issue) in issues.chain(others) {
            self.put(issue_id(scope, &key), began, issue, now);
        }
        self.drop_unused(began, now);
    }

    /// What there is for a Project, which is nothing if it had another scope.
    fn project_mut(&mut self, path: &str, scope: &[Text]) -> &mut Fetched {
        let project = self.projects.entry(path.to_owned()).or_default();
        if project.scope != scope {
            *project = Fetched {
                scope: scope.to_vec(),
                ..Fetched::default()
            };
        }
        project
    }

    /// Drops the Issues that belong to no Project any more, unless they are from after
    /// `began`.
    fn drop_unused(&mut self, began: Time, now: Time) {
        let projects = self.projects.values();
        let used: BTreeSet<String> = projects
            .flat_map(|project| {
                let keys = project.mine.iter().chain(&project.others);
                let keys = keys.chain(&project.every_issue.keys);
                keys.map(|key| issue_id(&project.scope, key))
            })
            .collect();
        self.issues
            .retain(|id, issue| used.contains(id) || is_newer(issue.at, began, now));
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
pub struct NetworkFile {
    /// Without its extension. None if there is no place for a cache.
    path: Option<PathBuf>,
    identity: Identity,
}

/// Keeps other processes from refreshing a source until it is dropped or the
/// process dies.
pub struct RefreshLock {
    /// None without a lock file.
    _file: Option<File>,
}

impl NetworkFile {
    /// `role` keeps an account and a host of the same name apart.
    fn new(role: &str, name: &str, base_url: &str) -> Self {
        let file = format!("{role}-{:016x}", hash(name));
        Self {
            path: xdg::cache_dir().map(|dir| dir.join(VERSION).join("sources").join(file)),
            identity: Identity {
                account: name.to_owned(),
                base_url: base_url.to_owned(),
            },
        }
    }

    /// How the source is doing, and what was fetched from it. A damaged file
    /// counts as missing. Takes no lock: writers replace the file in one step.
    fn load<T: Default + DeserializeOwned>(&self) -> (Standing, T) {
        let read = || {
            let bytes = fs::read(self.path.as_ref()?.with_extension("json")).ok()?;
            let file: Identified<T> = serde_json::from_slice(&bytes).ok()?;
            (file.identity == self.identity).then_some((file.standing, file.content))
        };
        read().unwrap_or_default()
    }

    pub fn standing(&self) -> Standing {
        self.load::<Map<String, Value>>().0
    }

    /// Saves what came of asking the source.
    pub fn record(&self, outcome: &Outcome) {
        self.update(|standing, _: &mut Map<String, Value>| {
            *standing = standing.after(outcome, clock::now());
        });
    }

    /// Saves this error if it means that nobody may ask the source for a while.
    pub fn record_rate_limit(&self, error: &Error) {
        if error.kind == Kind::RateLimited {
            self.record(&Outcome {
                failure: Some(error.clone()),
                has_answered: false,
                budget: None,
            });
        }
    }

    /// Waits until no other process refreshes this source, but not for longer
    /// than this: then it is None. Hold the lock for the whole fetch. Without a
    /// lock file it goes on: saving will warn.
    pub fn lock_refresh(&self, patience: Duration) -> Option<RefreshLock> {
        let start = Instant::now();
        let Some(Ok(file)) = self.lock_file("refresh.lock") else {
            return Some(RefreshLock { _file: None });
        };
        loop {
            match file.try_lock() {
                Ok(()) => return Some(RefreshLock { _file: Some(file) }),
                Err(TryLockError::Error(_)) => return Some(RefreshLock { _file: None }),
                Err(TryLockError::WouldBlock) if start.elapsed() < patience => {
                    thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::WouldBlock) => return None,
            }
        }
    }

    /// Applies one change to what the newest file has of the source.
    fn change<T>(&self, change: impl FnOnce(&mut T))
    where
        T: Default + Serialize + DeserializeOwned,
    {
        self.update(|_, content| change(content));
    }

    /// Applies one change to the newest file. A failure is only worth a warning.
    fn update<T>(&self, change: impl FnOnce(&mut Standing, &mut T))
    where
        T: Default + Serialize + DeserializeOwned,
    {
        let Some(path) = &self.path else {
            return;
        };
        let file = path.with_extension("json");
        let failed = |error| cant_cache(&file, &error);
        let save = || {
            // Only for this moment, unlike the other lock. It ends when the file
            // is dropped or the process dies.
            let lock = self.lock_file("write.lock").transpose().map_err(failed)?;
            lock.as_ref().map(File::lock).transpose().map_err(failed)?;
            let (mut standing, mut content) = self.load();
            change(&mut standing, &mut content);
            let changed = Identified {
                identity: self.identity.clone(),
                standing,
                content,
            };
            replace(&file, &changed)
        };
        if let Err(message) = save() {
            eprintln!("warning: {message}");
        }
    }

    /// Opens a file to lock.
    fn lock_file(&self, extension: &str) -> Option<io::Result<File>> {
        let file = self.path.as_ref()?.with_extension(extension);
        let open = || {
            if let Some(folder) = file.parent() {
                fs::create_dir_all(folder)?;
            }
            lock::open(&file)
        };
        Some(open())
    }
}

/// The file of one Tracker account.
pub struct TrackerFile {
    file: NetworkFile,
    /// Of the Project it was opened for.
    scope: Vec<Text>,
}

impl TrackerFile {
    pub fn of(tracker: &TrackerOf) -> Self {
        let url = tracker.account.base_url.as_ref();
        let url = url.map_or("", BaseUrl::as_str);
        Self {
            file: NetworkFile::new("tracker", tracker.name.as_str(), url),
            scope: tracker.scope.to_vec(),
        }
    }

    pub fn load(&self) -> TrackerSource {
        let (standing, source) = self.file.load();
        TrackerSource { standing, ..source }
    }

    pub fn source_file(&self) -> &NetworkFile {
        &self.file
    }

    /// Saves what a refresh got for one Project.
    pub fn save(&self, refresh: Refresh, facts: Option<Value>) {
        self.change(facts, |source| source.add(refresh, clock::now()));
    }

    /// Saves one Issue, or why it can't be read, as moira began to ask for it
    /// at this time. If the reason is a rate limit, it holds for everyone.
    pub fn save_issue(&self, key: &str, began: Time, issue: Result<Issue, Error>, facts: Value) {
        if let Err(error) = &issue {
            self.file.record_rate_limit(error);
        }
        self.change(Some(facts), |source| {
            source.put(issue_id(&self.scope, key), began, issue, clock::now());
        });
    }

    /// Saves only what the adapter remembers.
    pub fn save_facts(&self, facts: Value) {
        self.change(Some(facts), |_| {});
    }

    fn change(&self, facts: Option<Value>, change: impl FnOnce(&mut TrackerSource)) {
        self.file.change(|source: &mut TrackerSource| {
            source.facts = facts.or(source.facts.take());
            change(source);
        });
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
            position: None,
            is_in_current_cycle: None,
            extra: crate::tracker::Extra::default(),
        }
    }

    fn found(mine: &[Issue]) -> Result<Found, Error> {
        Ok(Found {
            issues: mine.to_vec(),
            others: Vec::new(),
        })
    }

    /// The refresh of a Project without a scope.
    fn refresh(project: &str, began: Time, result: Result<Found, Error>) -> Refresh<'_> {
        Refresh {
            project,
            scope: &[],
            list: IssueList::Mine,
            began,
            result,
        }
    }

    /// The same for everybody's Issues.
    fn refresh_every(began: Time, result: Result<Found, Error>) -> Refresh<'static> {
        Refresh {
            list: IssueList::EveryIssue,
            ..refresh(PROJECT, began, result)
        }
    }

    fn state<'a>(source: &'a TrackerSource, key: &str) -> Option<&'a str> {
        let issue = source.issue(&[], key)?.as_ref().unwrap();
        Some(&issue.state)
    }

    #[test]
    fn an_older_refresh_does_not_overwrite_a_newer_one() {
        let mut source = TrackerSource::default();
        source.add(refresh(PROJECT, 200, found(&[issue("A-1", "new")])), 300);

        source.add(refresh(PROJECT, 100, found(&[issue("A-1", "old")])), 300);
        let failure = Err(Error::new(Kind::Unavailable, "down"));
        source.add(refresh(PROJECT, 100, failure), 300);

        assert_eq!(state(&source, "A-1"), Some("new"));
        let project = source.project(PROJECT, &[]).unwrap();
        assert_eq!(project.last.at, Some(200));
        assert!(project.last.error.is_none());
    }

    #[test]
    fn an_issue_that_cannot_be_read_keeps_its_own_time() {
        let mut source = TrackerSource::default();
        let others = |issue| Found {
            issues: vec![self::issue("A-1", "")],
            others: vec![("A-2".to_owned(), issue)],
        };
        let read = others(Ok(issue("A-2", "old")));
        source.add(refresh(PROJECT, 100, Ok(read)), 100);
        let unread = others(Err(Error::new(Kind::Unavailable, "down")));
        source.add(refresh(PROJECT, 200, Ok(unread)), 200);

        let last = &source.project(PROJECT, &[]).unwrap().last;
        assert_eq!(last.at, Some(200));
        let fetched = |key| source.issue_fetched(&[], key);
        assert_eq!((fetched("A-1"), fetched("A-2")), (Some(200), Some(100)));
        assert!(!last.has_missed(fetched("A-1")));
        assert!(last.has_missed(fetched("A-2")));
    }

    /// Two Projects can share an Issue, so its own time counts and not only
    /// its Project's.
    #[test]
    fn an_issue_updated_since_the_refresh_began_stays() {
        let mut source = TrackerSource::default();
        source.add(refresh("/other", 200, found(&[issue("A-1", "new")])), 300);

        let both = [issue("A-1", "old"), issue("A-2", "old")];
        source.add(refresh(PROJECT, 100, found(&both)), 300);

        assert_eq!(state(&source, "A-1"), Some("new"));
        assert_eq!(state(&source, "A-2"), Some("old"));
    }

    #[test]
    fn a_time_in_the_future_is_overwritten() {
        let mut source = TrackerSource::default();
        let wrong = found(&[issue("A-1", "wrong clock")]);
        source.add(refresh(PROJECT, 900, wrong), 900);

        source.add(refresh(PROJECT, 100, found(&[issue("A-1", "right")])), 200);

        assert_eq!(state(&source, "A-1"), Some("right"));
    }

    #[test]
    fn everybodys_issues_stay_next_to_mine() {
        let mut source = TrackerSource::default();
        let all = found(&[issue("A-1", "old"), issue("A-2", "")]);
        source.add(refresh_every(100, all), 100);
        source.add(refresh(PROJECT, 200, found(&[issue("A-1", "new")])), 200);

        assert_eq!(state(&source, "A-1"), Some("new"));
        assert_eq!(state(&source, "A-2"), Some(""));
        let project = source.project(PROJECT, &[]).unwrap();
        assert_eq!(project.mine, ["A-1"]);
        assert_eq!(project.every_issue.keys, ["A-1", "A-2"]);
        assert_eq!(project.last.at, Some(200));
        assert_eq!(project.every_issue.last.at, Some(100));

        // A failure keeps them, and an answer without one drops it.
        let error = Error::new(Kind::Unavailable, "down");
        source.add(refresh_every(300, Err(error)), 300);
        let last = |source: &TrackerSource| {
            let last = &source.project(PROJECT, &[]).unwrap().every_issue.last;
            (last.at, last.tried, last.error.is_some())
        };
        assert_eq!(last(&source), (Some(100), Some(300), true));
        assert_eq!(state(&source, "A-2"), Some(""));
        let all = found(&[issue("A-1", "")]);
        source.add(refresh_every(400, all), 400);
        assert_eq!(last(&source), (Some(400), Some(400), false));
        assert_eq!(state(&source, "A-2"), None);
    }

    #[test]
    fn issues_no_project_has_any_more_are_dropped() {
        let mut source = TrackerSource::default();
        source.add(refresh(PROJECT, 100, found(&[issue("A-1", "")])), 100);
        source.add(refresh("/other", 100, found(&[issue("A-2", "")])), 100);

        source.add(refresh(PROJECT, 200, found(&[])), 200);

        assert_eq!(state(&source, "A-1"), None);
        assert_eq!(state(&source, "A-2"), Some(""));
    }
}

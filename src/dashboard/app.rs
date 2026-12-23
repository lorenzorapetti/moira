//! What the dashboard shows and what its keys do, without a terminal.

use std::collections::{BTreeMap, HashMap, HashSet};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::cache::LastRefresh;
use crate::clock::Time;
use crate::config::{Config, Layout, StateCategory};
use crate::dashboard::search::{Matches, search};
use crate::dashboard::shown::{Item, RowId, Shown, worktrees_of};
use crate::error::Error;
use crate::keys::{self, Action, Key, Keys};
use crate::list::{Row, SourceRow};

/// How long a message stays.
const MESSAGE_TIME: Time = 5000;

/// What was read at once.
#[derive(Default)]
pub struct Snapshot {
    pub projects: Vec<Row>,
    pub sources: Vec<SourceRow>,
    /// What went wrong, apart from the sources and `wt list`.
    pub problems: Vec<String>,
}

/// Which of the recorded Tabs are open.
pub enum OpenTabs {
    /// Rex wasn't asked yet.
    Unasked,
    /// Whether each window that Rex was asked about is open, by its ID.
    Known(HashMap<String, bool>),
    /// Rex can't answer, for this reason.
    Unknown(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Grouping {
    Project,
    Category,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Worktrees,
    Issues,
}

/// Which Issues are shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IssueFilter {
    All,
    WithWorktree,
    WithoutWorktree,
}

/// What a key asks for that the dashboard can't do by itself.
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Quit,
    Refresh,
    /// Fetch everybody's Issues from now on, or don't any more.
    ShowEveryIssue(bool),
    /// Open this URL in the browser.
    Browse(String),
}

pub struct Group<'a> {
    pub title: Title<'a>,
    pub rows: Vec<Shown<'a>>,
}

pub enum Title<'a> {
    Project(&'a Row),
    Category(&'a StateCategory),
    /// They have an Issue, but nothing was fetched about it.
    UnknownCategory,
    NoIssue,
}

/// Where the user is in a view.
#[derive(Default)]
struct Cursor {
    selected: Option<RowId>,
    /// The place of the selected row in the order shown, for when it is gone.
    place: usize,
    /// How many lines of the table are above the ones shown.
    scrolled: usize,
}

pub struct App {
    keys: Keys,
    categories: Vec<StateCategory>,
    /// The user's home folder, to shorten paths.
    pub home: Option<String>,
    pub snapshot: Snapshot,
    pub tabs: OpenTabs,
    /// From how many sources each Project is being fetched, by its path.
    fetching: BTreeMap<String, u32>,
    pub view: View,
    pub layout: Layout,
    pub grouping: Grouping,
    /// Everybody's Issues are shown, and not only mine.
    pub shows_every_issue: bool,
    pub issue_filter: IssueFilter,
    pub query: String,
    /// The keys go to the search box.
    pub is_searching: bool,
    in_worktrees: Cursor,
    in_issues: Cursor,
    message: Option<(String, Time)>,
}

impl App {
    pub fn new(config: &Config, layout: Layout, home: Option<String>) -> Self {
        Self {
            keys: config.keys.clone(),
            categories: config.state_categories.clone(),
            home,
            snapshot: Snapshot::default(),
            tabs: OpenTabs::Unasked,
            fetching: BTreeMap::new(),
            view: View::Worktrees,
            layout,
            grouping: Grouping::Project,
            shows_every_issue: false,
            issue_filter: IssueFilter::All,
            query: String::new(),
            is_searching: false,
            in_worktrees: Cursor::default(),
            in_issues: Cursor::default(),
            message: None,
        }
    }

    /// Shows what was read. The selection stays on its row.
    pub fn show(&mut self, snapshot: Snapshot) {
        self.snapshot = snapshot;
        self.settle();
    }

    pub fn fetch_began(&mut self, project: String) {
        *self.fetching.entry(project).or_default() += 1;
    }

    pub fn fetch_ended(&mut self, project: &str) {
        if let Some(sources) = self.fetching.get_mut(project) {
            *sources -= 1;
            if *sources == 0 {
                self.fetching.remove(project);
            }
        }
    }

    pub fn is_fetching(&self, project: &Row) -> bool {
        self.fetching.contains_key(&project.path)
    }

    /// How many Projects are being fetched.
    pub fn fetching(&self) -> usize {
        self.fetching.len()
    }

    /// Shows a message for a while.
    pub fn say(&mut self, message: impl Into<String>, now: Time) {
        self.message = Some((message.into(), now + MESSAGE_TIME));
    }

    pub fn message(&self, now: Time) -> Option<&str> {
        let (message, until) = self.message.as_ref()?;
        (now < *until).then_some(message)
    }

    /// The first key of an action, to show it.
    pub fn key_of(&self, action: Action) -> Option<Key> {
        let mut actions = self.keys.on(keys::DASHBOARD);
        let (_, keys) = actions.find(|(other, _)| *other == action)?;
        keys.into_iter().next()
    }

    pub fn press(&mut self, event: &KeyEvent, now: Time) -> Option<Effect> {
        if self.is_searching {
            return self.type_into_search(event);
        }
        // It clears the filter first, whatever else the user has on it.
        if event.code == KeyCode::Esc && !self.query.is_empty() {
            self.query.clear();
            self.settle();
            return None;
        }
        let action = Key::pressed(event).and_then(|key| {
            let mut actions = self.keys.on(keys::DASHBOARD);
            let (action, _) = actions.find(|(_, keys)| keys.contains(&key))?;
            Some(action)
        });
        match action {
            Some(Action::Quit) => return Some(Effect::Quit),
            Some(Action::Refresh) => return Some(Effect::Refresh),
            Some(Action::Up) => self.move_up(),
            Some(Action::Down) => self.move_down(),
            Some(Action::Search) => self.is_searching = true,
            Some(Action::SwitchGrouping) => {
                self.grouping = match self.grouping {
                    Grouping::Project => Grouping::Category,
                    Grouping::Category => Grouping::Project,
                };
                self.settle();
            }
            Some(Action::SwitchLayout) => {
                self.layout = match self.layout {
                    Layout::Table => Layout::Detail,
                    Layout::Detail => Layout::Table,
                };
            }
            Some(Action::SwitchView) => {
                self.view = match self.view {
                    View::Worktrees => View::Issues,
                    View::Issues => View::Worktrees,
                };
                self.settle();
            }
            Some(Action::ToggleEveryIssue | Action::FilterIssues)
                if self.view == View::Worktrees =>
            {
                self.say("That key is for the Issues view", now);
            }
            Some(Action::ToggleEveryIssue) => {
                self.shows_every_issue = !self.shows_every_issue;
                self.settle();
                return Some(Effect::ShowEveryIssue(self.shows_every_issue));
            }
            Some(Action::FilterIssues) => {
                self.issue_filter = match self.issue_filter {
                    IssueFilter::All => IssueFilter::WithWorktree,
                    IssueFilter::WithWorktree => IssueFilter::WithoutWorktree,
                    IssueFilter::WithoutWorktree => IssueFilter::All,
                };
                self.settle();
            }
            Some(Action::OpenPr) => {
                let url = self.selected()?.pr_url();
                return self.browse(url, now);
            }
            Some(Action::OpenIssue) => {
                let url = self.selected()?.issue_url();
                return self.browse(url, now);
            }
            Some(Action::Open | Action::Start) => {
                self.say("The dashboard can't open or start anything yet", now);
            }
            // The others come with cleanup.
            Some(Action::Select | Action::SelectCandidates | Action::Cleanup) => {}
            Some(Action::Confirm | Action::Cancel | Action::NextField) => {
                unreachable!("they are actions of other screens")
            }
            // In a terminal without a program it always ends what runs.
            None if is_ctrl(event, 'c') => return Some(Effect::Quit),
            None => {}
        }
        None
    }

    /// Opens a page, or says why there is none.
    fn browse(&mut self, url: Result<String, String>, now: Time) -> Option<Effect> {
        match url {
            Ok(url) => {
                self.say(format!("Opening {url}"), now);
                Some(Effect::Browse(url))
            }
            Err(reason) => {
                self.say(reason, now);
                None
            }
        }
    }

    fn type_into_search(&mut self, event: &KeyEvent) -> Option<Effect> {
        match event.code {
            KeyCode::Esc | KeyCode::Enter => self.is_searching = false,
            KeyCode::Up => self.move_up(),
            KeyCode::Down => self.move_down(),
            KeyCode::Backspace => {
                self.query.pop();
                self.settle();
            }
            _ if is_ctrl(event, 'c') => return Some(Effect::Quit),
            _ if is_ctrl(event, 'u') => {
                self.query.clear();
                self.settle();
            }
            KeyCode::Char(character) if (event.modifiers - KeyModifiers::SHIFT).is_empty() => {
                self.query.push(character);
                self.query_grew();
            }
            _ => {}
        }
        None
    }

    /// Adds pasted text to the search, without its ends of lines.
    pub fn paste(&mut self, text: &str) {
        if self.is_searching {
            self.query
                .extend(text.chars().filter(|character| !character.is_control()));
            self.query_grew();
        }
    }

    fn query_grew(&mut self) {
        // If the selected row is out, the first one left is the likeliest.
        self.in_worktrees.place = 0;
        self.in_issues.place = 0;
        self.settle();
    }

    fn cursor(&self) -> &Cursor {
        match self.view {
            View::Worktrees => &self.in_worktrees,
            View::Issues => &self.in_issues,
        }
    }

    fn cursor_mut(&mut self) -> &mut Cursor {
        match self.view {
            View::Worktrees => &mut self.in_worktrees,
            View::Issues => &mut self.in_issues,
        }
    }

    /// How many lines of the table are above the ones shown.
    pub fn scrolled(&self) -> usize {
        self.cursor().scrolled
    }

    pub fn set_scrolled(&mut self, lines: usize) {
        self.cursor_mut().scrolled = lines;
    }

    fn move_up(&mut self) {
        self.select(self.cursor().place.saturating_sub(1));
    }

    fn move_down(&mut self) {
        self.select(self.cursor().place + 1);
    }

    /// Selects the row at this place, or else the last one.
    fn select(&mut self, place: usize) {
        let mut ids = self.shown_ids();
        let place = place.min(ids.len().saturating_sub(1));
        let cursor = self.cursor_mut();
        cursor.place = place;
        cursor.selected = (place < ids.len()).then(|| ids.swap_remove(place));
    }

    /// Finds the selected row again after a change, or else selects what is in its place.
    fn settle(&mut self) {
        let ids = self.shown_ids();
        let Cursor {
            selected, place, ..
        } = self.cursor();
        let found = ids.iter().position(|id| Some(id) == selected.as_ref());
        self.select(found.unwrap_or(*place));
    }

    fn shown_ids(&self) -> Vec<RowId> {
        let groups = self.groups();
        let rows = groups.iter().flat_map(|group| &group.rows);
        rows.map(Shown::id).collect()
    }

    pub fn is_selected(&self, shown: &Shown) -> bool {
        self.cursor().selected.as_ref() == Some(&shown.id())
    }

    pub fn selected(&self) -> Option<Shown<'_>> {
        let rows = self.groups().into_iter().flat_map(|group| group.rows);
        rows.into_iter().find(|shown| self.is_selected(shown))
    }

    /// How many rows a view has with this search.
    pub fn count(&self, view: View) -> usize {
        let projects = self.snapshot.projects.iter();
        projects.map(|project| self.find(project, view).len()).sum()
    }

    /// The rows of the view that the search found, in their groups and the order shown.
    pub fn groups(&self) -> Vec<Group<'_>> {
        let projects = self.snapshot.projects.iter();
        let found = projects.map(|project| (project, self.find(project, self.view)));
        match self.grouping {
            Grouping::Project => found
                .filter(|(project, rows)| {
                    let has_more = project.missing || !project.unmanaged.is_empty();
                    let shows_more = self.view == View::Worktrees && self.query.trim().is_empty();
                    !rows.is_empty() || shows_more && has_more
                })
                .map(|(project, rows)| Group {
                    title: Title::Project(project),
                    rows,
                })
                .collect(),
            Grouping::Category => {
                let categories = self.categories.iter().map(Title::Category);
                let mut groups: Vec<Group> = categories
                    .chain([Title::UnknownCategory, Title::NoIssue])
                    .map(|title| Group {
                        title,
                        rows: Vec::new(),
                    })
                    .collect();
                for shown in found.flat_map(|(_, rows)| rows) {
                    let mut all = groups.iter_mut();
                    let group = all.find(|group| group.title.is_of(&shown.item));
                    let group = group.expect("the last two are for what is in no category");
                    group.rows.push(shown);
                }
                groups.retain(|group| !group.rows.is_empty());
                groups
            }
        }
    }

    /// The rows of a Project in a view that the search found.
    fn find<'a>(&self, project: &'a Row, view: View) -> Vec<Shown<'a>> {
        let items: Vec<Item> = match view {
            View::Worktrees => project.worktrees.iter().map(Item::Worktree).collect(),
            View::Issues => self.issues(project).collect(),
        };
        let shown = items.into_iter().filter_map(|item| {
            let matches = self.search(project, &item)?;
            Some(Shown {
                project,
                item,
                matches,
            })
        });
        shown.collect()
    }

    /// The Issues of a Project that pass the filters: mine first, and then the others if
    /// they are shown.
    fn issues<'a>(&self, project: &'a Row) -> impl Iterator<Item = Item<'a>> {
        let others = self.shows_every_issue.then_some(&project.every_issue);
        let mut seen = HashSet::new();
        let filter = self.issue_filter;
        let all = project.issues.iter().chain(others.into_iter().flatten());
        all.filter(move |issue| seen.insert(&issue.key))
            .map(|issue| Item::Issue {
                issue,
                worktrees: worktrees_of(project, &issue.key),
            })
            .filter(move |item| match (filter, item) {
                (IssueFilter::WithWorktree, item) => !item.worktrees().is_empty(),
                (IssueFilter::WithoutWorktree, item) => item.worktrees().is_empty(),
                (IssueFilter::All, _) => true,
            })
    }

    fn search(&self, project: &Row, item: &Item) -> Option<Matches<4>> {
        let worktrees = item.worktrees().iter();
        // The first is the one shown.
        let branches: Vec<&str> = worktrees.map(|worktree| &*worktree.branch).collect();
        let key = item.key().unwrap_or("");
        let title = item.details().map_or("", |details| &details.title);
        search(
            &self.query,
            [&project.name, &branches.join(" "), key, title],
        )
    }

    /// What the user should know, apart from the rows.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        // First, because the rows only have a `?` for it.
        if let OpenTabs::Unknown(reason) = &self.tabs {
            notes.push(format!("Tabs unknown: {reason}"));
        }
        notes.extend(self.snapshot.problems.iter().cloned());
        notes.extend(self.failures(|project| project.error.as_ref()));
        for source in &self.snapshot.sources {
            let warnings = source.warnings().into_iter();
            notes.extend(warnings.map(|warning| format!("{}: {warning}", source.source)));
        }
        if self.shows_every_issue {
            let failures = self.failures(|project| {
                let error = project.every_issue_refresh.as_ref()?.error.as_ref()?;
                // It is there already if my Issues failed for the same reason.
                let mine = project
                    .tracker
                    .as_ref()
                    .and_then(|last| last.error.as_ref());
                mine.is_none_or(|mine| mine.message != error.message)
                    .then_some(error)
            });
            let failures = failures.into_iter();
            notes.extend(failures.map(|failure| format!("every Issue of {failure}")));
        }
        notes
    }

    /// What failed for which Projects, once for each reason.
    fn failures<'a>(&'a self, find: impl Fn(&'a Row) -> Option<&'a Error>) -> Vec<String> {
        let mut failures: Vec<(&str, Vec<&str>)> = Vec::new();
        for project in &self.snapshot.projects {
            let Some(error) = find(project) else {
                continue;
            };
            let mut known = failures.iter_mut();
            match known.find(|(message, _)| *message == error.message) {
                Some((_, names)) => names.push(&project.name),
                None => failures.push((&error.message, vec![&project.name])),
            }
        }
        failures
            .into_iter()
            .map(|(message, names)| format!("{}: {message}", names.join(", ")))
            .collect()
    }

    /// How the last refreshes of all Projects went, one for each of their sources.
    pub fn refreshes(&self) -> impl Iterator<Item = &LastRefresh> {
        let shows_every = self.shows_every_issue && self.view == View::Issues;
        self.snapshot.projects.iter().flat_map(move |project| {
            let every = project
                .every_issue_refresh
                .iter()
                .filter(move |_| shows_every);
            project.tracker.iter().chain(&project.forge).chain(every)
        })
    }
}

impl Title<'_> {
    /// Whether an item belongs under this title, if it is under none before it.
    fn is_of(&self, item: &Item) -> bool {
        match self {
            Self::Project(_) => false,
            Self::Category(category) => {
                let details = item.details();
                details.is_some_and(|details| details.category == category.name.as_str())
            }
            Self::UnknownCategory => item.key().is_some(),
            Self::NoIssue => true,
        }
    }
}

fn is_ctrl(event: &KeyEvent, letter: char) -> bool {
    event.code == KeyCode::Char(letter) && event.modifiers == KeyModifiers::CONTROL
}

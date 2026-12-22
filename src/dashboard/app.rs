//! What the dashboard shows and what its keys do, without a terminal.

use std::collections::{BTreeMap, HashMap};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::cache::LastRefresh;
use crate::clock::Time;
use crate::config::{Config, Layout, StateCategory};
use crate::dashboard::search::{Matches, search};
use crate::keys::{Action, Key, Keys};
use crate::list::{Row, SourceRow, Worktree};

/// The screen's name in the config.
const SCREEN: &str = "dashboard";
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

/// What a key asks for that the dashboard can't do by itself.
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Quit,
    Refresh,
}

pub struct Group<'a> {
    pub title: Title<'a>,
    pub worktrees: Vec<Shown<'a>>,
}

pub enum Title<'a> {
    Project(&'a Row),
    Category(&'a StateCategory),
    /// They have an Issue, but nothing was fetched about it.
    UnknownCategory,
    NoIssue,
}

/// A Worktree that the search found.
pub struct Shown<'a> {
    pub project: &'a Row,
    pub worktree: &'a Worktree,
    /// In the Project's name, the branch, the Issue's key and its title.
    pub matches: Matches<4>,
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
    pub grouping: Grouping,
    pub query: String,
    /// The keys go to the search box.
    pub is_searching: bool,
    /// The path of the selected Worktree.
    selected: Option<String>,
    /// Its place in the order shown, for when it is gone.
    place: usize,
    /// How many lines of the table are above the ones shown.
    pub scrolled: usize,
    message: Option<(String, Time)>,
}

impl App {
    pub fn new(config: &Config, layout: Layout, home: Option<String>, now: Time) -> Self {
        let mut app = Self {
            keys: config.keys.clone(),
            categories: config.state_categories.clone(),
            home,
            snapshot: Snapshot::default(),
            tabs: OpenTabs::Unasked,
            fetching: BTreeMap::new(),
            grouping: Grouping::Project,
            query: String::new(),
            is_searching: false,
            selected: None,
            place: 0,
            scrolled: 0,
            message: None,
        };
        if matches!(layout, Layout::Detail) {
            app.say_no_detail(now);
        }
        app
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

    fn say_no_detail(&mut self, now: Time) {
        self.say("The detail layout isn't built yet", now);
    }

    /// The first key of an action, to show it.
    pub fn key_of(&self, action: Action) -> Option<Key> {
        let mut actions = self.keys.on(SCREEN);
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
            let mut actions = self.keys.on(SCREEN);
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
            Some(Action::SwitchLayout) => self.say_no_detail(now),
            Some(Action::SwitchView) => self.say_no_issues(now),
            // The others come with the rest of the dashboard.
            Some(
                Action::Open
                | Action::OpenPr
                | Action::OpenIssue
                | Action::Start
                | Action::Select
                | Action::SelectCandidates
                | Action::Cleanup
                | Action::ToggleEveryIssue
                | Action::FilterIssues,
            ) => {}
            Some(Action::Confirm | Action::Cancel | Action::NextField) => {
                unreachable!("they are actions of other screens")
            }
            // In a terminal without a program it always ends what runs.
            None if is_ctrl(event, 'c') => return Some(Effect::Quit),
            None => {}
        }
        None
    }

    fn say_no_issues(&mut self, now: Time) {
        self.say("The Issues view isn't built yet", now);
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
                // If the selected row is out, the first one left is the likeliest.
                self.place = 0;
                self.settle();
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
            self.place = 0;
            self.settle();
        }
    }

    fn move_up(&mut self) {
        self.select(self.place.saturating_sub(1));
    }

    fn move_down(&mut self) {
        self.select(self.place + 1);
    }

    /// Selects the row at this place, or else the last one.
    fn select(&mut self, place: usize) {
        let paths = self.shown_paths();
        self.place = place.min(paths.len().saturating_sub(1));
        self.selected = paths.into_iter().nth(self.place);
    }

    /// Finds the selected row again after a change, or else selects what is in its place.
    fn settle(&mut self) {
        let paths = self.shown_paths();
        let place = paths
            .iter()
            .position(|path| Some(path) == self.selected.as_ref());
        self.select(place.unwrap_or(self.place));
    }

    fn shown_paths(&self) -> Vec<String> {
        let groups = self.groups();
        let worktrees = groups.iter().flat_map(|group| &group.worktrees);
        worktrees.map(|shown| shown.worktree.path.clone()).collect()
    }

    pub fn is_selected(&self, worktree: &Worktree) -> bool {
        self.selected.as_ref() == Some(&worktree.path)
    }

    /// The Worktrees the search found, in their groups and the order shown.
    pub fn groups(&self) -> Vec<Group<'_>> {
        let projects = self.snapshot.projects.iter();
        let found = projects.map(|project| {
            let worktrees = project.worktrees.iter();
            let found = worktrees.filter_map(|worktree| self.find(project, worktree));
            (project, found.collect::<Vec<Shown>>())
        });
        match self.grouping {
            Grouping::Project => found
                .filter(|(project, worktrees)| {
                    let has_more = project.missing || !project.unmanaged.is_empty();
                    !worktrees.is_empty() || self.query.trim().is_empty() && has_more
                })
                .map(|(project, worktrees)| Group {
                    title: Title::Project(project),
                    worktrees,
                })
                .collect(),
            Grouping::Category => {
                let categories = self.categories.iter().map(Title::Category);
                let mut groups: Vec<Group> = categories
                    .chain([Title::UnknownCategory, Title::NoIssue])
                    .map(|title| Group {
                        title,
                        worktrees: Vec::new(),
                    })
                    .collect();
                for shown in found.flat_map(|(_, worktrees)| worktrees) {
                    let mut all = groups.iter_mut();
                    let group = all.find(|group| group.title.is_of(shown.worktree));
                    let group = group.expect("the last two are for what is in no category");
                    group.worktrees.push(shown);
                }
                groups.retain(|group| !group.worktrees.is_empty());
                groups
            }
        }
    }

    fn find<'a>(&self, project: &'a Row, worktree: &'a Worktree) -> Option<Shown<'a>> {
        let issue = worktree.issue.as_ref();
        let key = issue.map_or("", |issue| &issue.key);
        let details = issue.and_then(|issue| issue.details.as_ref());
        let title = details.map_or("", |details| &details.title);
        let fields = [project.name.as_str(), &worktree.branch, key, title];
        Some(Shown {
            project,
            worktree,
            matches: search(&self.query, fields)?,
        })
    }

    /// What the user should know, apart from the rows.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        // First, because the rows only have a `?` for it.
        if let OpenTabs::Unknown(reason) = &self.tabs {
            notes.push(format!("Tabs unknown: {reason}"));
        }
        notes.extend(self.snapshot.problems.iter().cloned());
        let mut failures: Vec<(&str, Vec<&str>)> = Vec::new();
        for project in &self.snapshot.projects {
            let Some(error) = &project.error else {
                continue;
            };
            let mut known = failures.iter_mut();
            match known.find(|(message, _)| *message == error.message) {
                Some((_, names)) => names.push(&project.name),
                None => failures.push((&error.message, vec![&project.name])),
            }
        }
        notes.extend(
            failures
                .into_iter()
                .map(|(message, names)| format!("{}: {message}", names.join(", "))),
        );
        for source in &self.snapshot.sources {
            let warnings = source.warnings().into_iter();
            notes.extend(warnings.map(|warning| format!("{}: {warning}", source.source)));
        }
        notes
    }

    /// How the last refreshes of all Projects went, one for each of their sources.
    pub fn refreshes(&self) -> impl Iterator<Item = &LastRefresh> {
        let projects = self.snapshot.projects.iter();
        projects.flat_map(|project| project.tracker.iter().chain(&project.forge))
    }
}

impl Title<'_> {
    /// Whether a Worktree belongs under this title, if it is under none before it.
    fn is_of(&self, worktree: &Worktree) -> bool {
        let issue = worktree.issue.as_ref();
        match self {
            Self::Project(_) => false,
            Self::Category(category) => issue
                .and_then(|issue| issue.details.as_ref())
                .is_some_and(|details| details.category == category.name.as_str()),
            Self::UnknownCategory => issue.is_some(),
            Self::NoIssue => true,
        }
    }
}

fn is_ctrl(event: &KeyEvent, letter: char) -> bool {
    event.code == KeyCode::Char(letter) && event.modifiers == KeyModifiers::CONTROL
}

//! What the dashboard shows and what its keys do, without a terminal.

use std::collections::{BTreeMap, HashMap};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::cache::LastRefresh;
use crate::clock::Time;
use crate::config::{Config, Layout, StateCategory};
use crate::dashboard::search::{Matches, search};
use crate::dashboard::shown::{Item, RowId, Shown, names, worktrees_of};
use crate::error::Error;
use crate::keys::{self, Action, Key, Keys};
use crate::list::{ListedIssue, Row, SourceRow};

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
    /// Those that share the Issues under it, of which none has a Worktree yet.
    Projects(Vec<&'a Row>),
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
    /// Rex runs, and the daemon doesn't.
    pub lacks_daemon: bool,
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
            lacks_daemon: false,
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

    /// Whether any Project of the row is being fetched.
    pub fn is_fetching_for(&self, shown: &Shown) -> bool {
        let mut projects = shown.projects.iter();
        projects.any(|project| self.is_fetching(project))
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
        self.find(view).len()
    }

    /// The rows of the view that the search found, in their groups and the order shown.
    pub fn groups(&self) -> Vec<Group<'_>> {
        let titles: Vec<Title> = match self.grouping {
            Grouping::Project => self.snapshot.projects.iter().map(Title::Project).collect(),
            Grouping::Category => {
                let categories = self.categories.iter().map(Title::Category);
                categories
                    .chain([Title::UnknownCategory, Title::NoIssue])
                    .collect()
            }
        };
        let with_title = |title| Group {
            title,
            rows: Vec::new(),
        };
        let mut groups: Vec<Group> = titles.into_iter().map(with_title).collect();
        for shown in self.find(self.view) {
            let at = groups.iter().position(|group| group.title.is_of(&shown));
            let at = at.unwrap_or_else(|| {
                // Only what several Projects share has no group yet.
                groups.push(with_title(Title::Projects(shown.projects.clone())));
                groups.len() - 1
            });
            groups[at].rows.push(shown);
        }
        let shows_more = self.view == View::Worktrees && self.query.trim().is_empty();
        groups.retain(|group| {
            let has_more = match &group.title {
                Title::Project(project) => project.missing || !project.unmanaged.is_empty(),
                _ => false,
            };
            !group.rows.is_empty() || shows_more && has_more
        });
        groups
    }

    /// The rows of a view that the search found.
    fn find(&self, view: View) -> Vec<Shown<'_>> {
        let items: Vec<(Vec<&Row>, Item)> = match view {
            View::Worktrees => {
                let projects = self.snapshot.projects.iter();
                let items = projects.flat_map(|project| {
                    let worktrees = project.worktrees.iter();
                    worktrees.map(move |worktree| (vec![project], Item::Worktree(worktree)))
                });
                items.collect()
            }
            View::Issues => self.issues(),
        };
        let shown = items.into_iter().filter_map(|(projects, item)| {
            let matches = self.search(&projects, &item)?;
            Some(Shown {
                projects,
                item,
                matches,
            })
        });
        shown.collect()
    }

    /// The Issues that pass the filters, each once: mine first, and then the others if they
    /// are shown.
    fn issues(&self) -> Vec<(Vec<&Row>, Item<'_>)> {
        let projects = &self.snapshot.projects;
        let mine = projects.iter().map(|project| (project, &project.issues));
        let others = projects.iter().filter(|_| self.shows_every_issue);
        let others = others.map(|project| (project, &project.every_issue));

        // Where each is listed. Projects that share the scope of a Tracker list the same ones.
        let mut found: Vec<Vec<(&Row, &ListedIssue)>> = Vec::new();
        let mut places: HashMap<&str, usize> = HashMap::new();
        for (project, issues) in mine.chain(others) {
            for issue in issues {
                let place = *places.entry(&issue.details.url).or_insert(found.len());
                if place == found.len() {
                    found.push(Vec::new());
                }
                let listed = &mut found[place];
                // Mine is in both lists of a Project.
                if !listed.iter().any(|(known, _)| known.path == project.path) {
                    listed.push((project, issue));
                }
            }
        }

        let items = found.into_iter().filter_map(|listed| {
            let (_, first) = listed[0];
            let worktrees = worktrees_of(projects, |issue| {
                let details = issue.details.as_ref();
                details.is_some_and(|details| details.url == first.details.url)
            });
            let is_shown = match self.issue_filter {
                IssueFilter::All => true,
                IssueFilter::WithWorktree => !worktrees.is_empty(),
                IssueFilter::WithoutWorktree => worktrees.is_empty(),
            };
            if !is_shown {
                return None;
            }
            let projects: Vec<&Row> = match worktrees.first() {
                Some((project, _)) => vec![project],
                // In their usual order, whoever lists it as mine, so that those that share
                // several Issues are one group.
                None => {
                    let all = projects.iter();
                    let is_in = |project: &&Row| {
                        let mut listed = listed.iter();
                        listed.any(|(known, _)| known.path == project.path)
                    };
                    all.filter(is_in).collect()
                }
            };
            // As its own Project lists it, which can have its own State categories.
            let mut all = listed.iter();
            let own = all.find(|(project, _)| project.path == projects[0].path);
            let issue = own.map_or(first, |(_, issue)| issue);
            Some((projects, Item::Issue { issue, worktrees }))
        });
        items.collect()
    }

    fn search(&self, projects: &[&Row], item: &Item) -> Option<Matches<4>> {
        // The first is the one shown.
        let more = item.more_worktrees().iter().map(|(_, worktree)| *worktree);
        let worktrees = item.worktree().into_iter().chain(more);
        let branches: Vec<&str> = worktrees.map(|worktree| &*worktree.branch).collect();
        let key = item.key().unwrap_or("");
        let title = item.details().map_or("", |details| &details.title);
        search(
            &self.query,
            [&names(projects), &branches.join(" "), key, title],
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
            let failures = self.failures(Row::every_issue_error).into_iter();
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
    /// Whether a row belongs under this title, if it is under none before it.
    fn is_of(&self, shown: &Shown) -> bool {
        let is_in = |projects: &[&Row]| {
            let paths = projects.iter().map(|project| &project.path);
            paths.eq(shown.projects.iter().map(|project| &project.path))
        };
        match self {
            Self::Project(project) => is_in(&[project]),
            Self::Projects(projects) => is_in(projects),
            Self::Category(category) => {
                let details = shown.item.details();
                details.is_some_and(|details| details.category == category.name.as_str())
            }
            Self::UnknownCategory => shown.item.key().is_some(),
            Self::NoIssue => true,
        }
    }
}

fn is_ctrl(event: &KeyEvent, letter: char) -> bool {
    event.code == KeyCode::Char(letter) && event.modifiers == KeyModifiers::CONTROL
}

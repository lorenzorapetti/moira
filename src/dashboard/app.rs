//! What the dashboard shows and what its keys do, without a terminal.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::cache::{LastRefresh, SourceKind};
use crate::clock::Time;
use crate::config::{Config, Layout, StateCategory, Text, WORKTREES};
use crate::dashboard::actions::{
    NameQuery, NamesFound, Opening, Order, Outcome, Said, ToStart, UPDATED,
};
use crate::dashboard::dialog::{
    Answer, Dialog, HooksDialog, Left, Place, SessionDialog, StartDialog,
};
use crate::dashboard::input::Input;
use crate::dashboard::search::{Matches, search};
use crate::dashboard::shown::{Item, RowId, Shown, names, worktrees_of};
use crate::dashboard::states::{SharedState, by_state};
use crate::error::{Error, Kind};
use crate::keys::{self, Action, Key, Keys};
use crate::list::{Details, ListedIssue, Row, SourceRow, Worktree};
use crate::open::{ChosenSession, Destination};
use crate::wt::Hooks;

/// How long a message stays, for each of its lines.
const MESSAGE_TIME: Time = 5000;
const NO_TRACKER: &str =
    "No Project has a Tracker yet. Give one an account and a scope in config.toml.";

/// What was read at once.
#[derive(Default)]
pub struct Snapshot {
    pub projects: Vec<Row>,
    pub sources: Vec<SourceRow>,
    /// What went wrong, apart from the sources and `wt list`.
    pub problems: Vec<String>,
    /// A newer moira wrote the state, so this is the last that could be read.
    pub is_outdated: bool,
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
    /// By State category among the Worktrees of all Trackers, and by the Tracker's own
    /// states in its view.
    State,
}

/// In the order of the header.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum View {
    Worktrees,
    /// The Issues of the Tracker account with this name.
    Tracker(String),
}

impl View {
    /// Whether the user calls it this. An account called `WORKTREES` can't be named.
    fn is_named(&self, name: &str) -> bool {
        let is_worktrees = name.eq_ignore_ascii_case(WORKTREES);
        match self {
            Self::Worktrees => is_worktrees,
            Self::Tracker(account) => !is_worktrees && name == account,
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Worktrees => WORKTREES,
            Self::Tracker(account) => account,
        }
    }

    /// Whether its rows are Issues, and not Worktrees.
    pub fn shows_issues(&self) -> bool {
        matches!(self, Self::Tracker(_))
    }
}

/// Which view to switch to.
#[derive(Clone, Copy)]
enum Neighbour {
    Previous,
    Next,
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
    Open(Order),
    /// Open the Tab of a Worktree, in this session.
    HandOff(Destination, ChosenSession),
    Start(ToStart),
    /// Look up names for the branch in the dialog.
    Suggest(NameQuery),
}

/// What an action does right now. There is only one at a time.
pub struct Work {
    pub what: String,
    /// The dialog to go back to if it is refused.
    start: Option<StartDialog>,
    /// What was said about it before the user answered a question, to say it again.
    said: Vec<Said>,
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
    State(SharedState<'a>),
    /// They have an Issue, but nothing was fetched about it.
    UnknownCategory,
    NoIssue,
}

/// Where the user is in a view.
struct Cursor {
    selected: Option<RowId>,
    /// The place of the selected row in the order shown, for when it is gone.
    place: usize,
    /// How many lines of the table are above the ones shown.
    scrolled: usize,
}

impl Cursor {
    const TOP: Self = Self {
        selected: None,
        place: 0,
        scrolled: 0,
    };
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
    worktrees_grouping: Grouping,
    /// Of all Tracker views.
    issues_grouping: Grouping,
    /// Everybody's Issues are shown, and not only mine.
    pub shows_every_issue: bool,
    pub issue_filter: IssueFilter,
    /// Only the Issues of the current cycle are shown, where there is one.
    wants_current_cycle: bool,
    /// The names of the views that come first.
    view_order: Vec<Text>,
    pub query: Input,
    /// The keys go to the search box.
    pub is_searching: bool,
    /// Those of the views the user was in.
    cursors: BTreeMap<View, Cursor>,
    pub dialog: Option<Dialog>,
    /// The one that shows once the user leaves the search box, whose keys it would get.
    waiting: Option<Dialog>,
    pub work: Option<Work>,
    messages: Vec<Said>,
    /// Until when they stay.
    messages_until: Time,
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
            worktrees_grouping: Grouping::Project,
            issues_grouping: Grouping::State,
            shows_every_issue: false,
            issue_filter: IssueFilter::All,
            wants_current_cycle: config.dashboard.current_cycle,
            view_order: config.dashboard.view_order.clone(),
            query: Input::default(),
            is_searching: false,
            cursors: BTreeMap::new(),
            dialog: None,
            waiting: None,
            work: None,
            messages: Vec::new(),
            messages_until: 0,
        }
    }

    /// Goes to the view with this name, or else to the first one, before this snapshot
    /// is shown. Fails if there is no such view.
    pub fn start_in(&mut self, name: Option<&str>, snapshot: &Snapshot) -> Result<(), Error> {
        let mut views = self.views_of(snapshot);
        let place = match name {
            Some(name) => views.iter().position(|view| view.is_named(name)),
            None => Some(0),
        };
        let Some(place) = place else {
            let names: Vec<&str> = views.iter().map(View::name).collect();
            let message = format!(
                "there is no view {:?}, use one of {}",
                name.unwrap_or_default(),
                names.join(", ")
            );
            return Err(Error::new(Kind::Usage, message));
        };
        self.view = views.swap_remove(place);
        Ok(())
    }

    /// Shows what was read. The selection stays on its row.
    pub fn show(&mut self, snapshot: Snapshot) {
        self.snapshot = snapshot;
        if !self.views().contains(&self.view) {
            self.view = View::Worktrees;
        }
        self.settle();
    }

    /// The Worktrees, and one view for each account that a Project uses. Those that
    /// the config doesn't order come last, the Worktrees before the accounts by name.
    pub fn views(&self) -> Vec<View> {
        self.views_of(&self.snapshot)
    }

    fn views_of(&self, snapshot: &Snapshot) -> Vec<View> {
        let accounts = snapshot.projects.iter();
        let accounts = accounts.filter_map(|project| project.account.clone());
        let views: BTreeSet<View> = accounts
            .map(View::Tracker)
            .chain([View::Worktrees])
            .collect();
        let mut views: Vec<View> = views.into_iter().collect();
        views.sort_by_key(|view| {
            let mut order = self.view_order.iter();
            let place = order.position(|name| view.is_named(name.as_str()));
            place.unwrap_or(usize::MAX)
        });
        views
    }

    /// Goes to the view next to the current one. The first and the last are neighbours too.
    fn switch_view(&mut self, neighbour: Neighbour, now: Time) {
        let mut views = self.views();
        let count = views.len();
        if count == 1 {
            self.say(NO_TRACKER, now);
            return;
        }
        let at = views.iter().position(|view| *view == self.view);
        let at = at.unwrap_or(0);
        let wanted = match neighbour {
            Neighbour::Previous => at.checked_sub(1).unwrap_or(count - 1),
            Neighbour::Next => (at + 1) % count,
        };
        self.view = views.swap_remove(wanted);
        self.settle();
    }

    /// Whether the last refresh couldn't fetch the Issues of this account that are shown.
    pub fn is_failing(&self, account: &str) -> bool {
        let mut sources = self.snapshot.sources.iter();
        let is_failing = sources.any(|source| {
            let is_tracker = matches!(source.source.kind, SourceKind::Tracker(_));
            is_tracker && source.source.name == account && source.error.is_some()
        });
        let mut projects = self.snapshot.projects.iter();
        let mut every_issue_failed = || {
            projects.any(|project| project.uses(account) && project.every_issue_error().is_some())
        };
        is_failing || self.shows_every_issue && every_issue_failed()
    }

    pub fn grouping(&self) -> Grouping {
        match self.view {
            View::Worktrees => self.worktrees_grouping,
            View::Tracker(_) => self.issues_grouping,
        }
    }

    fn grouping_mut(&mut self) -> &mut Grouping {
        match self.view {
            View::Worktrees => &mut self.worktrees_grouping,
            View::Tracker(_) => &mut self.issues_grouping,
        }
    }

    /// Whether any Issue of the current view could be in a current cycle.
    pub fn has_current_cycle(&self) -> bool {
        match &self.view {
            View::Worktrees => false,
            View::Tracker(account) => self.has_current_cycle_in(account),
        }
    }

    /// Whether the current view has only the Issues of the current cycle.
    pub fn shows_current_cycle(&self) -> bool {
        self.wants_current_cycle && self.has_current_cycle()
    }

    fn has_current_cycle_in(&self, account: &str) -> bool {
        let projects = self.snapshot.projects.iter();
        let mut issues = projects
            .filter(|project| project.uses(account))
            .flat_map(|project| {
                let others = project.every_issue.iter();
                let others = others.filter(|_| self.shows_every_issue);
                project.issues.iter().chain(others)
            });
        issues.any(|issue| issue.details.is_in_current_cycle.is_some())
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

    /// Whether something on the screen moves.
    pub fn is_animated(&self) -> bool {
        let is_waiting = match &self.dialog {
            Some(Dialog::Start(start)) => start.is_waiting(),
            _ => false,
        };
        is_waiting || self.work.is_some() || self.fetching() > 0
    }

    /// Shows a message for a while.
    pub fn say(&mut self, message: impl Into<String>, now: Time) {
        self.tell(vec![Said::fine(message)], now);
    }

    /// Shows several messages, which stay longer. Problems come first, because there may
    /// be no room for all.
    pub fn tell(&mut self, mut messages: Vec<Said>, now: Time) {
        messages.sort_by_key(|said| !said.is_problem);
        let lines = Time::try_from(messages.len()).unwrap_or(1);
        self.messages = messages;
        self.messages_until = now + lines * MESSAGE_TIME;
    }

    pub fn messages(&self, now: Time) -> &[Said] {
        if now < self.messages_until {
            &self.messages
        } else {
            &[]
        }
    }

    /// The first key of an action, to show it.
    pub fn key_of(&self, action: Action) -> Option<Key> {
        self.key_on(keys::DASHBOARD, action)
    }

    /// The same for an action of a dialog.
    pub fn dialog_key_of(&self, action: Action) -> Option<Key> {
        self.key_on(keys::DIALOGS, action)
    }

    fn key_on(&self, screen: &str, action: Action) -> Option<Key> {
        let mut actions = self.keys.on(screen);
        let (_, keys) = actions.find(|(other, _)| *other == action)?;
        keys.into_iter().next()
    }

    pub fn press(&mut self, event: &KeyEvent, now: Time) -> Option<Effect> {
        if let Some(dialog) = self.dialog.take() {
            return self.press_in(dialog, event, now);
        }
        if self.is_searching {
            return self.type_into_search(event);
        }
        // It clears the filter first, whatever else the user has on it.
        if event.code == KeyCode::Esc && !self.query.text().is_empty() {
            self.query = Input::default();
            self.settle();
            return None;
        }
        match self.keys.pressed(keys::DASHBOARD, event) {
            // It could end between making a Worktree and storing its link.
            Some(Action::Quit) if self.work.is_some() && !is_ctrl(event, 'c') => {
                self.refuse_while_working(now);
            }
            Some(Action::Quit) => return Some(Effect::Quit),
            Some(Action::Refresh) => return Some(Effect::Refresh),
            Some(Action::Up) => self.move_up(),
            Some(Action::Down) => self.move_down(),
            Some(Action::Search) => self.is_searching = true,
            Some(Action::SwitchGrouping) => {
                *self.grouping_mut() = match self.grouping() {
                    Grouping::Project => Grouping::State,
                    Grouping::State => Grouping::Project,
                };
                self.settle();
            }
            Some(Action::SwitchLayout) => {
                self.layout = match self.layout {
                    Layout::Table => Layout::Detail,
                    Layout::Detail => Layout::Table,
                };
            }
            Some(Action::SwitchView) => self.switch_view(Neighbour::Next, now),
            Some(Action::PreviousView) => self.switch_view(Neighbour::Previous, now),
            Some(Action::ToggleEveryIssue | Action::FilterIssues | Action::ToggleCurrentCycle)
                if !self.view.shows_issues() =>
            {
                self.say("That key is for the views with Issues", now);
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
            Some(Action::ToggleCurrentCycle) if !self.has_current_cycle() => {
                self.say("There is no current cycle here", now);
            }
            Some(Action::ToggleCurrentCycle) => {
                self.wants_current_cycle = !self.wants_current_cycle;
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
            Some(Action::Open | Action::Start) if self.work.is_some() => {
                self.refuse_while_working(now);
            }
            Some(Action::Open) if self.snapshot.is_outdated => {
                self.tell(vec![Said::problem(UPDATED)], now);
            }
            Some(Action::Open) => return self.open(),
            Some(Action::Start) => match self.to_start()? {
                Ok(to_start) => {
                    self.begin(format!("Starting {}", to_start.key), None, Vec::new());
                    return Some(Effect::Start(to_start));
                }
                Err(reason) => self.say(reason, now),
            },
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

    fn refuse_while_working(&mut self, now: Time) {
        if let Some(Work { what, .. }) = &self.work {
            let message = format!("Still busy: {what}. Only ctrl-c quits without waiting for it");
            self.say(message, now);
        }
    }

    fn begin(&mut self, what: String, start: Option<StartDialog>, said: Vec<Said>) {
        self.messages.clear();
        self.work = Some(Work { what, start, said });
    }

    /// Goes to the Worktree of the selected row, or asks how to make one for its Issue.
    fn open(&mut self) -> Option<Effect> {
        let shown = self.selected()?;
        if let Some(worktree) = shown.worktree() {
            let opening = Opening::Worktree {
                project: shown.project().path.clone(),
                branch: worktree.branch.clone(),
                path: worktree.path.clone(),
            };
            let hooks = Hooks::Approved;
            return Some(self.begin_opening(Order { opening, hooks }, None));
        }
        let Item::Issue { key, details, .. } = &shown.item else {
            return None;
        };
        let places = shown.projects.iter().map(|project| Place {
            name: project.name.clone(),
            path: project.path.clone(),
        });
        let lists_it = |project: &&Row| {
            let mut listed = project.issues.iter().chain(&project.every_issue);
            listed.any(|issue| issue.details.url == details.url)
        };
        let sharing = self.snapshot.projects.iter().filter(lists_it);
        let dialog = StartDialog::new(
            (*key).to_owned(),
            details.title.clone(),
            places.collect(),
            sharing.map(|project| project.path.clone()).collect(),
        );
        let query = dialog.query();
        self.dialog = Some(Dialog::Start(dialog));
        Some(Effect::Suggest(query))
    }

    fn begin_opening(&mut self, order: Order, start: Option<StartDialog>) -> Effect {
        let what = format!("Opening {}", order.opening.branch());
        self.begin(what, start, Vec::new());
        Effect::Open(order)
    }

    /// The Issue of the selected row, or why it can't be Started.
    fn to_start(&self) -> Option<Result<ToStart, String>> {
        let shown = self.selected()?;
        let projects = shown.projects.iter().map(|project| project.path.clone());
        let (key, branch) = match &shown.item {
            Item::Issue { key, .. } => ((*key).to_owned(), None),
            Item::Worktree(worktree) => match &worktree.issue {
                None => return Some(Err("This Worktree has no Issue".to_owned())),
                // Only a guess, and a Start changes the Tracker.
                Some(issue) if issue.guess => {
                    return Some(Err(format!(
                        "{} is only a guess: Start it in the view of its account, or link it \
                         with `moira link` first",
                        issue.key
                    )));
                }
                Some(issue) => (issue.key.clone(), Some(worktree.branch.clone())),
            },
        };
        Some(Ok(ToStart {
            projects: projects.collect(),
            key,
            branch,
        }))
    }

    fn press_in(&mut self, mut dialog: Dialog, event: &KeyEvent, now: Time) -> Option<Effect> {
        if is_ctrl(event, 'c') {
            return Some(Effect::Quit);
        }
        let is_text = dialog.takes(event);
        let action = self.keys.pressed(keys::DIALOGS, event);
        match action.filter(|_| !is_text) {
            Some(Action::Confirm) => return self.confirm(dialog, now),
            Some(Action::Cancel) => {
                match dialog.leave() {
                    Left::Back(before) => self.dialog = Some(*before),
                    Left::Gone(said) => self.tell(said, now),
                }
                return None;
            }
            Some(Action::NextField) => dialog.next_field(),
            Some(Action::Up) => dialog.move_up(),
            Some(Action::Down) => dialog.move_down(),
            _ => dialog.edit(|input| input.press(event)),
        }
        self.dialog = Some(dialog);
        None
    }

    fn confirm(&mut self, dialog: Dialog, now: Time) -> Option<Effect> {
        if self.snapshot.is_outdated {
            let mut said = vec![Said::problem(UPDATED)];
            if let Left::Gone(before) = dialog.leave() {
                said.extend(before);
            }
            self.tell(said, now);
            return None;
        }
        match dialog.confirm() {
            Answer::Open(order, start) => Some(self.begin_opening(order, start)),
            Answer::HandOff(destination, session, said) => {
                self.begin(format!("Opening {}", destination.branch), None, said);
                Some(Effect::HandOff(destination, session))
            }
            Answer::NotYet(dialog) => {
                self.dialog = Some(dialog);
                None
            }
        }
    }

    /// Gives the names that were looked up to the dialog that asked for them, if it is
    /// still there.
    pub fn names_found(&mut self, names: NamesFound) {
        let dialog = self.dialog.as_mut().or(self.waiting.as_mut());
        let refused = self.work.as_mut().and_then(|work| work.start.as_mut());
        if let Some(start) = dialog.and_then(Dialog::start_mut).or(refused) {
            start.take_names(names);
        }
    }

    /// Shows a dialog that nobody waits for, with what came of the action before it.
    fn ask(&mut self, dialog: Dialog, mut said: Vec<Said>, now: Time) {
        if self.is_searching {
            said.push(Said::fine(
                "There is a question: leave the search to see it",
            ));
            self.waiting = Some(dialog);
        } else {
            self.dialog = Some(dialog);
        }
        self.tell(said, now);
    }

    /// Ends the current action, and says what came of it.
    pub fn done(&mut self, said: Vec<Said>, now: Time) {
        let before = self.work.take().map(|work| work.said);
        self.tell([before.unwrap_or_default(), said].concat(), now);
    }

    /// The same for a Worktree the user opened, which can lead to another question.
    pub fn opened(&mut self, outcome: Outcome, now: Time) {
        let start = self.work.as_mut().and_then(|work| work.start.take());
        match outcome {
            Outcome::Over(said) => self.done(said, now),
            Outcome::Refused(reason) => match start {
                Some(mut start) => {
                    self.work = None;
                    start.problem = Some(reason);
                    self.ask(Dialog::Start(start), Vec::new(), now);
                }
                None => self.done(vec![Said::problem(reason)], now),
            },
            Outcome::HooksNeeded { order, hooks } => {
                self.work = None;
                let dialog = HooksDialog::new(order, hooks, start);
                self.ask(Dialog::Hooks(dialog), Vec::new(), now);
            }
            Outcome::SessionNeeded {
                said,
                destination,
                project,
                sessions,
            } => {
                self.work = None;
                let dialog = SessionDialog::new(project, sessions, destination, said.clone());
                self.ask(Dialog::Session(dialog), said, now);
            }
        }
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
            KeyCode::Esc | KeyCode::Enter => {
                self.is_searching = false;
                self.dialog = self.waiting.take();
            }
            KeyCode::Up => self.move_up(),
            KeyCode::Down => self.move_down(),
            _ if is_ctrl(event, 'c') => return Some(Effect::Quit),
            _ => {
                let length = self.query.text().len();
                self.query.press(event);
                match self.query.text().len().cmp(&length) {
                    Ordering::Less => self.settle(),
                    Ordering::Equal => {}
                    Ordering::Greater => self.query_grew(),
                }
            }
        }
        None
    }

    /// Adds pasted text to the dialog or the search, without its ends of lines.
    pub fn paste(&mut self, text: &str) {
        if let Some(dialog) = &mut self.dialog {
            dialog.edit(|input| {
                input.insert(text);
                true
            });
        } else if self.is_searching {
            self.query.insert(text);
            self.query_grew();
        }
    }

    fn query_grew(&mut self) {
        // If the selected row is out, the first one left is the likeliest.
        for cursor in self.cursors.values_mut() {
            cursor.place = 0;
        }
        self.settle();
    }

    fn cursor(&self) -> &Cursor {
        self.cursors.get(&self.view).unwrap_or(&Cursor::TOP)
    }

    fn cursor_mut(&mut self) -> &mut Cursor {
        let cursor = self.cursors.entry(self.view.clone());
        cursor.or_insert(Cursor::TOP)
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
    pub fn count(&self, view: &View) -> usize {
        self.find(view).len()
    }

    /// The rows of the view that the search found, in their groups and the order shown.
    pub fn groups(&self) -> Vec<Group<'_>> {
        let titles: Vec<Title> = match (self.grouping(), &self.view) {
            (Grouping::Project, _) => self.snapshot.projects.iter().map(Title::Project).collect(),
            (Grouping::State, View::Tracker(_)) => {
                let groups = by_state(self.find(&self.view)).into_iter();
                let groups = groups.map(|(state, rows)| Group {
                    title: Title::State(state),
                    rows,
                });
                return groups.collect();
            }
            (Grouping::State, View::Worktrees) => {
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
        for shown in self.find(&self.view) {
            let at = groups.iter().position(|group| group.title.is_of(&shown));
            let at = at.unwrap_or_else(|| {
                // Only what several Projects share has no group yet.
                groups.push(with_title(Title::Projects(shown.projects.clone())));
                groups.len() - 1
            });
            groups[at].rows.push(shown);
        }
        let shows_more = self.view == View::Worktrees && self.query.text().trim().is_empty();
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
    fn find(&self, view: &View) -> Vec<Shown<'_>> {
        let items: Vec<(Vec<&Row>, Item)> = match view {
            View::Worktrees => {
                let projects = self.snapshot.projects.iter();
                let items = projects.flat_map(|project| {
                    let worktrees = project.worktrees.iter();
                    worktrees.map(move |worktree| (vec![project], Item::Worktree(worktree)))
                });
                items.collect()
            }
            View::Tracker(account) => self.issues(account),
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

    /// The Issues of an account that pass the filters, each once: mine first, and then the
    /// others if they are shown.
    fn issues(&self, account: &str) -> Vec<(Vec<&Row>, Item<'_>)> {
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

        // An account without cycles still shows its Issues.
        let only_current_cycle = self.wants_current_cycle && self.has_current_cycle_in(account);
        let items = found.into_iter().filter_map(|listed| {
            // Another account can list it too, and even have its Worktree.
            let mut here = listed.iter().filter(|(project, _)| project.uses(account));
            let (_, first) = here.next()?;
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
                    all.filter(|project| project.uses(account) && is_in(project))
                        .collect()
                }
            };
            let (details, fetched) = details_in(projects[0], &listed, &worktrees)?;
            if details.kind.is_done_or_cancelled() {
                return None;
            }
            if only_current_cycle && details.is_in_current_cycle != Some(true) {
                return None;
            }
            let item = Item::Issue {
                key: &first.key,
                details,
                fetched,
                worktrees,
            };
            Some((projects, item))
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
            self.query.text(),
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
        let shows_every = self.shows_every_issue && self.view.shows_issues();
        self.snapshot.projects.iter().flat_map(move |project| {
            let every = project
                .every_issue_refresh
                .iter()
                .filter(move |_| shows_every);
            project.tracker.iter().chain(&project.forge).chain(every)
        })
    }
}

/// What this Project says about an Issue that is listed in these and has these Worktrees,
/// and when that was fetched.
fn details_in<'a>(
    project: &Row,
    listed: &[(&'a Row, &'a ListedIssue)],
    worktrees: &[(&'a Row, &'a Worktree)],
) -> Option<(&'a Details, Option<Time>)> {
    let mut listed = listed.iter();
    if let Some((_, issue)) = listed.find(|(known, _)| known.path == project.path) {
        return Some((&issue.details, issue.fetched));
    }
    // A Project can have a Worktree for an Issue that it doesn't list, such as one that is
    // done or cancelled by its own State categories.
    let mut worktrees = worktrees.iter();
    let (_, worktree) = worktrees.find(|(known, _)| known.path == project.path)?;
    let issue = worktree.issue.as_ref()?;
    Some((issue.details.as_ref()?, issue.fetched))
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
            // It comes with its rows.
            Self::State(_) => false,
            Self::UnknownCategory => shown.item.key().is_some(),
            Self::NoIssue => true,
        }
    }
}

fn is_ctrl(event: &KeyEvent, letter: char) -> bool {
    event.code == KeyCode::Char(letter) && event.modifiers == KeyModifiers::CONTROL
}

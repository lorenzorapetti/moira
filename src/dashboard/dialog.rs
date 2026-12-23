//! The questions the dashboard asks before it opens a Worktree.

use ratatui::crossterm::event::KeyEvent;

use crate::dashboard::actions::{
    InProject, NameQuery, NamesFound, Opening, Order, Said, SessionChoice, WorktreeAt,
};
use crate::dashboard::input::Input;
use crate::open::ChosenSession;
use crate::wt::{Hook, Hooks};

pub enum Dialog {
    Start(StartDialog),
    Hooks(HooksDialog),
    Session(SessionDialog),
}

/// Asks for the branch and the Project of an Issue's first Worktree.
pub struct StartDialog {
    pub key: String,
    pub title: String,
    /// Never empty. The user has to choose if there are several.
    pub projects: Vec<ProjectChoice>,
    /// The paths of all Projects that have the Issue, also in other accounts.
    pub sharing: Vec<String>,
    pub chosen: Option<usize>,
    pub branch: Input,
    /// The user changed the branch, so it stays.
    is_edited: bool,
    /// None until they are looked up.
    pub names: Option<NamesFound>,
    pub field: Field,
    /// Why it couldn't go on.
    pub problem: Option<String>,
}

/// A Project the user can choose.
pub struct ProjectChoice {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Branch,
    Project,
}

impl StartDialog {
    pub fn new(
        key: String,
        title: String,
        projects: Vec<ProjectChoice>,
        sharing: Vec<String>,
    ) -> Self {
        let is_clear = projects.len() == 1;
        Self {
            key,
            title,
            projects,
            sharing,
            chosen: is_clear.then_some(0),
            branch: Input::default(),
            is_edited: false,
            names: None,
            field: if is_clear {
                Field::Branch
            } else {
                Field::Project
            },
            problem: None,
        }
    }

    /// What to look up for it.
    pub fn query(&self) -> NameQuery {
        NameQuery {
            key: self.key.clone(),
            title: self.title.clone(),
            projects: self
                .projects
                .iter()
                .map(|project| project.path.clone())
                .collect(),
        }
    }

    /// Takes the names, unless they are for another Issue. Two Trackers can use the same
    /// key.
    pub fn take_names(&mut self, names: NamesFound) {
        if names.query == self.query() {
            if self.is_waiting() {
                self.problem = None;
            }
            self.names = Some(names);
            self.suggest();
        }
    }

    /// Whether the name for the branch is still being looked up.
    pub fn is_waiting(&self) -> bool {
        self.names.is_none() && !self.is_edited
    }

    /// Whether confirming Starts the Issue, once that is known.
    pub fn starts(&self) -> Option<bool> {
        Some(self.found_in_chosen()?.starts)
    }

    /// What was found for the chosen Project.
    fn found_in_chosen(&self) -> Option<&InProject> {
        let path = &self.projects[self.chosen?].path;
        let mut found = self.names.as_ref()?.projects.iter();
        found.find(|project| project.path == *path)
    }

    /// Fills in the branch for the chosen Project, unless the user has their own.
    fn suggest(&mut self) {
        if self.is_edited {
            return;
        }
        if let Some(NamesFound { suggested, .. }) = &self.names {
            let linked = self.found_in_chosen();
            let linked = linked.and_then(|project| project.linked.as_ref());
            self.branch = Input::new(linked.unwrap_or(&suggested.name));
        }
    }

    /// What the user wants, or None if something is missing. The dialog then says what.
    fn order(&mut self) -> Option<Order> {
        let branch = self.branch.text().trim().to_owned();
        let problem = if self.chosen.is_none() {
            self.field = Field::Project;
            "Choose the Project first"
        } else if self.is_waiting() {
            "The name for the branch isn't there yet: wait, or type one"
        } else if branch.is_empty() {
            self.field = Field::Branch;
            "The branch needs a name"
        } else {
            self.problem = None;
            return Some(Order {
                opening: Opening::Issue {
                    project: self.projects[self.chosen?].path.clone(),
                    key: self.key.clone(),
                    branch,
                    sharing: self.sharing.clone(),
                },
                hooks: Hooks::Approved,
            });
        };
        self.problem = Some(problem.to_owned());
        None
    }
}

/// Asks what to do with hooks nobody approved.
pub struct HooksDialog {
    pub hooks: Vec<Hook>,
    /// None until the user chooses, so that a stray key never runs them.
    pub selected: Option<usize>,
    order: Order,
    /// The dialog that led to it, to go back to.
    start: Option<StartDialog>,
}

impl HooksDialog {
    pub const CHOICES: [(&'static str, Hooks); 2] = [
        ("Run them this time", Hooks::All),
        ("Skip every hook", Hooks::Skip),
    ];

    pub fn new(order: Order, hooks: Vec<Hook>, start: Option<StartDialog>) -> Self {
        Self {
            hooks,
            selected: None,
            order,
            start,
        }
    }
}

/// Asks for the session where a Project's new Tabs open.
pub struct SessionDialog {
    /// The Project's name.
    pub project: String,
    /// Never empty.
    pub sessions: Vec<SessionChoice>,
    pub selected: usize,
    worktree: WorktreeAt,
    /// What came of opening the Worktree so far, to say it again at the end.
    said: Vec<Said>,
}

impl SessionDialog {
    pub fn new(
        project: String,
        sessions: Vec<SessionChoice>,
        worktree: WorktreeAt,
        said: Vec<Said>,
    ) -> Self {
        Self {
            project,
            sessions,
            selected: 0,
            worktree,
            said,
        }
    }
}

/// What a dialog asks for once the user confirms it.
pub enum Answer {
    /// To open this. The dialog comes back if that is refused.
    Open(Order, Option<StartDialog>),
    /// With what was said about the Worktree before.
    HandOff(WorktreeAt, ChosenSession, Vec<Said>),
    /// Something is missing, so the dialog stays.
    NotYet(Dialog),
}

/// What leaving a dialog leads to.
pub enum Left {
    /// The dialog before it.
    Back(Box<Dialog>),
    /// Nothing more, and this is what to say.
    Gone(Vec<Said>),
}

impl Dialog {
    /// The start dialog, also if another one covers it.
    pub fn start_mut(&mut self) -> Option<&mut StartDialog> {
        match self {
            Self::Start(start) => Some(start),
            Self::Hooks(hooks) => hooks.start.as_mut(),
            Self::Session(_) => None,
        }
    }

    /// Whether a key only types a character, whatever else it does.
    pub fn takes(&self, event: &KeyEvent) -> bool {
        self.is_typing() && Input::is_character(event)
    }

    fn is_typing(&self) -> bool {
        matches!(self, Self::Start(start) if start.field == Field::Branch)
    }

    pub fn edit(&mut self, change: impl FnOnce(&mut Input) -> bool) {
        if let Self::Start(start) = self
            && start.field == Field::Branch
        {
            let old = start.branch.text().to_owned();
            // Moving the cursor doesn't make it the user's own.
            if change(&mut start.branch) && start.branch.text() != old {
                start.is_edited = true;
                start.problem = None;
            }
        }
    }

    pub fn next_field(&mut self) {
        if let Self::Start(start) = self
            && start.projects.len() > 1
        {
            start.field = match start.field {
                Field::Branch => Field::Project,
                Field::Project => Field::Branch,
            };
        }
    }

    pub fn move_up(&mut self) {
        self.select(|selected, count| {
            selected.map_or(count - 1, |selected| selected.saturating_sub(1))
        });
    }

    pub fn move_down(&mut self) {
        self.select(|selected, count| selected.map_or(0, |selected| (selected + 1).min(count - 1)));
    }

    fn select(&mut self, choose: impl FnOnce(Option<usize>, usize) -> usize) {
        match self {
            Self::Start(start) => {
                start.chosen = Some(choose(start.chosen, start.projects.len()));
                start.problem = None;
                start.suggest();
            }
            Self::Hooks(hooks) => {
                hooks.selected = Some(choose(hooks.selected, HooksDialog::CHOICES.len()));
            }
            Self::Session(session) => {
                session.selected = choose(Some(session.selected), session.sessions.len());
            }
        }
    }

    pub fn confirm(self) -> Answer {
        match self {
            Self::Start(mut start) => match start.order() {
                Some(order) => Answer::Open(order, Some(start)),
                None => Answer::NotYet(Self::Start(start)),
            },
            Self::Hooks(dialog) => {
                let Some(selected) = dialog.selected else {
                    return Answer::NotYet(Self::Hooks(dialog));
                };
                let (_, hooks) = HooksDialog::CHOICES[selected];
                let order = Order {
                    hooks,
                    ..dialog.order
                };
                Answer::Open(order, dialog.start)
            }
            Self::Session(mut dialog) => {
                let choice = dialog.sessions.swap_remove(dialog.selected);
                Answer::HandOff(dialog.worktree, choice.session, dialog.said)
            }
        }
    }

    pub fn leave(self) -> Left {
        match self {
            Self::Start(_) | Self::Hooks(HooksDialog { start: None, .. }) => Left::Gone(Vec::new()),
            Self::Hooks(HooksDialog {
                start: Some(start), ..
            }) => Left::Back(Box::new(Self::Start(start))),
            Self::Session(mut dialog) => {
                dialog
                    .said
                    .push(Said::no_tab(&dialog.worktree.destination.branch));
                Left::Gone(dialog.said)
            }
        }
    }
}

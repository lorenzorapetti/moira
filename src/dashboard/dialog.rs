//! The questions the dashboard asks before it opens a Worktree.

use ratatui::crossterm::event::KeyEvent;

use crate::dashboard::actions::{Destination, Named, Opening, Order, SessionChoice, ToName};
use crate::dashboard::input::Input;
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
    pub projects: Vec<Place>,
    /// The paths of all Projects that list the Issue, also in other accounts.
    pub sharing: Vec<String>,
    pub chosen: Option<usize>,
    pub branch: Input,
    /// The user changed the branch, so it stays.
    is_edited: bool,
    /// None until they are looked up.
    pub named: Option<Named>,
    pub field: Field,
    /// Why it couldn't go on.
    pub problem: Option<String>,
}

/// A Project to choose.
pub struct Place {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Branch,
    Project,
}

impl StartDialog {
    pub fn new(key: String, title: String, projects: Vec<Place>, sharing: Vec<String>) -> Self {
        let is_clear = projects.len() == 1;
        Self {
            key,
            title,
            projects,
            sharing,
            chosen: is_clear.then_some(0),
            branch: Input::default(),
            is_edited: false,
            named: None,
            field: if is_clear {
                Field::Branch
            } else {
                Field::Project
            },
            problem: None,
        }
    }

    /// What to look up for it.
    pub fn to_name(&self) -> ToName {
        ToName {
            key: self.key.clone(),
            title: self.title.clone(),
            projects: self
                .projects
                .iter()
                .map(|place| place.path.clone())
                .collect(),
        }
    }

    pub fn name(&mut self, named: Named) {
        if named.key == self.key {
            if self.is_waiting() {
                self.problem = None;
            }
            self.named = Some(named);
            self.suggest();
        }
    }

    /// Whether the name for the branch is still being looked up.
    pub fn is_waiting(&self) -> bool {
        self.named.is_none() && !self.is_edited
    }

    /// Whether confirming Starts the Issue, once that is known.
    pub fn starts(&self) -> Option<bool> {
        self.named.as_ref()?.starts.get(self.chosen?).copied()
    }

    /// Fills in the branch for the chosen Project, unless the user has their own.
    fn suggest(&mut self) {
        if self.is_edited {
            return;
        }
        if let Some(Named { suggested, .. }) = &self.named {
            let linked = self
                .chosen
                .and_then(|at| suggested.linked.get(at)?.as_ref());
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
    pub selected: usize,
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
            selected: 0,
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
    destination: Destination,
}

impl SessionDialog {
    pub fn new(project: String, sessions: Vec<SessionChoice>, destination: Destination) -> Self {
        Self {
            project,
            sessions,
            selected: 0,
            destination,
        }
    }
}

/// What a dialog asks for once the user confirms it.
pub enum Answer {
    /// To open this. The dialog comes back if that is refused.
    Open(Order, Option<StartDialog>),
    HandOff(Destination, String),
    /// Something is missing, so the dialog stays.
    NotYet(Dialog),
}

impl Dialog {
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
                hooks.selected = choose(Some(hooks.selected), HooksDialog::CHOICES.len());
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
                let (_, hooks) = HooksDialog::CHOICES[dialog.selected];
                let order = Order {
                    hooks,
                    ..dialog.order
                };
                Answer::Open(order, dialog.start)
            }
            Self::Session(mut dialog) => {
                let session = dialog.sessions.swap_remove(dialog.selected);
                Answer::HandOff(dialog.destination, session.id)
            }
        }
    }

    /// The dialog to go back to, or what to say about leaving this one.
    pub fn cancel(self) -> Result<Self, Option<String>> {
        match self {
            Self::Start(_) => Err(None),
            Self::Hooks(dialog) => dialog.start.map(Self::Start).ok_or(None),
            Self::Session(dialog) => {
                let branch = dialog.destination.branch;
                Err(Some(format!("{branch} got no Tab, and its Worktree stays")))
            }
        }
    }
}

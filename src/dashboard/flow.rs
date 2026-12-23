//! The one action the dashboard does at a time, from the key that asks for it to its end,
//! with the questions in between.

use ratatui::crossterm::event::KeyEvent;

use crate::dashboard::actions::{NamesFound, Order, Outcome, Said, ToStart, UPDATED};
use crate::dashboard::app::Effect;
use crate::dashboard::dialog::{Answer, Dialog, HooksDialog, Left, SessionDialog, StartDialog};
use crate::keys::Action;

/// What an action does right now.
pub struct Work {
    pub what: String,
    /// The dialog to go back to if it is refused.
    return_to: Option<StartDialog>,
    /// What was said about it before the user answered a question, to say it again.
    said: Vec<Said>,
}

#[derive(Default)]
pub struct Flow {
    /// The question that shows, and gets the keys.
    pub dialog: Option<Dialog>,
    /// The one that shows once the user leaves the search box, whose keys it would get.
    waiting: Option<Dialog>,
    pub work: Option<Work>,
}

/// What a key in a dialog leads to.
pub enum Pressed {
    /// The next step begins.
    Began(Effect),
    /// It is over, and this is what to say.
    Over(Vec<Said>),
    /// The dialog stays, or the one before it is back.
    Asking,
}

impl Flow {
    fn begin(&mut self, what: String, return_to: Option<StartDialog>, said: Vec<Said>) {
        self.work = Some(Work {
            what,
            return_to,
            said,
        });
    }

    pub fn start(&mut self, to_start: ToStart) -> Effect {
        self.begin(format!("Starting {}", to_start.key), None, Vec::new());
        Effect::Start(to_start)
    }

    /// Opens a Worktree. The start dialog that led to it comes back if that is refused.
    pub fn open(&mut self, order: Order, return_to: Option<StartDialog>) -> Effect {
        let what = format!("Opening {}", order.opening.branch());
        self.begin(what, return_to, Vec::new());
        Effect::Open(order)
    }

    /// Asks how to make the Worktree of an Issue.
    pub fn ask_for_worktree(&mut self, dialog: StartDialog) -> Effect {
        let query = dialog.query();
        self.dialog = Some(Dialog::Start(dialog));
        Effect::Suggest(query)
    }

    /// Whether something about it moves on the screen.
    pub fn is_animated(&self) -> bool {
        let is_waiting = match &self.dialog {
            Some(Dialog::Start(start)) => start.is_waiting(),
            _ => false,
        };
        is_waiting || self.work.is_some()
    }

    /// Passes a key on to the dialog that shows, with what it means there. Nothing is
    /// confirmed any more once a newer moira wrote the state.
    pub fn press(
        &mut self,
        event: &KeyEvent,
        action: Option<Action>,
        is_outdated: bool,
    ) -> Pressed {
        let Some(mut dialog) = self.dialog.take() else {
            return Pressed::Asking;
        };
        let is_text = dialog.takes(event);
        match action.filter(|_| !is_text) {
            Some(Action::Confirm) if is_outdated => {
                let mut said = vec![Said::problem(UPDATED)];
                if let Left::Gone(before) = dialog.leave() {
                    said.extend(before);
                }
                return Pressed::Over(said);
            }
            Some(Action::Confirm) => return self.confirm(dialog),
            Some(Action::Cancel) => match dialog.leave() {
                Left::Back(before) => dialog = *before,
                Left::Gone(said) => return Pressed::Over(said),
            },
            Some(Action::NextField) => dialog.next_field(),
            Some(Action::Up) => dialog.move_up(),
            Some(Action::Down) => dialog.move_down(),
            _ => dialog.edit(|input| input.press(event)),
        }
        self.dialog = Some(dialog);
        Pressed::Asking
    }

    fn confirm(&mut self, dialog: Dialog) -> Pressed {
        match dialog.confirm() {
            Answer::Open(order, start) => Pressed::Began(self.open(order, start)),
            Answer::HandOff(worktree, session, said) => {
                let what = format!("Opening {}", worktree.destination.branch);
                self.begin(what, None, said);
                Pressed::Began(Effect::HandOff(worktree, session))
            }
            Answer::NotYet(dialog) => {
                self.dialog = Some(dialog);
                Pressed::Asking
            }
        }
    }

    /// Gives the names that were looked up to the dialog that asked for them, if it is
    /// still there.
    pub fn names_found(&mut self, names: NamesFound) {
        let dialog = self.dialog.as_mut().or(self.waiting.as_mut());
        let refused = self.work.as_mut().and_then(|work| work.return_to.as_mut());
        if let Some(start) = dialog.and_then(Dialog::start_mut).or(refused) {
            start.take_names(names);
        }
    }

    /// Ends the current action. Returns all there is to say about it.
    pub fn done(&mut self, said: Vec<Said>) -> Vec<Said> {
        let before = self.work.take().map(|work| work.said);
        [before.unwrap_or_default(), said].concat()
    }

    /// The same for a Worktree the user opened, which can lead to another question.
    pub fn opened(&mut self, outcome: Outcome, is_searching: bool) -> Vec<Said> {
        let start = self.work.as_mut().and_then(|work| work.return_to.take());
        let (dialog, mut said) = match (outcome, start) {
            (Outcome::Over(said), _) => return self.done(said),
            (Outcome::Refused(reason), None) => return self.done(vec![Said::problem(reason)]),
            (Outcome::Refused(reason), Some(mut start)) => {
                start.problem = Some(reason);
                (Dialog::Start(start), Vec::new())
            }
            (Outcome::HooksNeeded { order, hooks }, start) => {
                let dialog = HooksDialog::new(order, hooks, start);
                (Dialog::Hooks(dialog), Vec::new())
            }
            (
                Outcome::SessionNeeded {
                    said,
                    worktree,
                    project,
                    sessions,
                },
                _,
            ) => {
                let dialog = SessionDialog::new(project, sessions, worktree, said.clone());
                (Dialog::Session(dialog), said)
            }
        };
        self.work = None;
        if is_searching {
            let text = "There is a question: leave the search to see it";
            said.push(Said::fine(text));
            self.waiting = Some(dialog);
        } else {
            self.dialog = Some(dialog);
        }
        said
    }

    /// Shows the question that waited for the end of the search, if there is one.
    pub fn search_ended(&mut self) {
        self.dialog = self.waiting.take();
    }
}

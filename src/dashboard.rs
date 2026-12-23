//! The dashboard: every Worktree of all Projects in the terminal, kept up to date.

mod actions;
mod app;
mod desk;
mod dialog;
mod draw;
#[cfg(test)]
mod fixtures;
mod input;
mod schedule;
mod screen;
mod search;
mod shown;
mod states;
#[cfg(test)]
mod tests;

use std::io::{self, IsTerminal};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyEventKind};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

use crate::browser;
use crate::clock;
use crate::config::{Config, Layout};
use crate::dashboard::actions::{NamesFound, Outcome, Said};
use crate::dashboard::app::{App, Effect, Snapshot};
use crate::dashboard::desk::{Desk, RexReport};
use crate::dashboard::schedule::{Reading, Refresh, Schedule};
use crate::dashboard::screen::Screen;
use crate::error::{Error, Kind};
use crate::refresh::Progress;
use crate::xdg;

/// How often to look whether something is due, and to show how old the rows are.
const TICK: Duration = Duration::from_secs(1);

/// What the threads tell the one that draws.
enum Message {
    Input(Event),
    /// The terminal can't be read any more.
    NoInput(io::Error),
    Signal(i32),
    Read(Snapshot),
    FetchBegan(String),
    FetchEnded(String),
    /// With what to tell the user if it failed.
    Refreshed(Refresh, Option<String>),
    Rex(RexReport),
    /// The browser couldn't be opened, for this reason.
    NoBrowser(String),
    /// With the path of the Project the Worktree is new in, if it is.
    Opened(Outcome, Option<String>),
    Started(Vec<Said>),
    NamesFound(NamesFound),
}

/// Why the dashboard ends.
enum End {
    Quit,
    Signal(i32),
}

/// Runs until the user quits. It starts in the view with this name, or else in the first.
pub fn run(config: Config, layout: Option<Layout>, view: Option<&str>) -> Result<(), Error> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        let message = "the dashboard needs a terminal: `moira list` works without one, and \
                       `moira --help` shows the other commands";
        return Err(Error::new(Kind::Usage, message));
    }
    let layout = layout.unwrap_or(config.dashboard.layout);
    let home = xdg::home().and_then(|home| home.into_os_string().into_string().ok());
    let app = App::new(&config, layout, home);
    let schedule = Schedule::new(&config.refresh);
    let desk = Arc::new(Desk::new(config)?);
    let (sender, messages) = mpsc::channel();
    let mut dashboard = Dashboard {
        app,
        schedule,
        desk,
        sender,
        is_checking_rex: false,
    };
    // What the last run left, so that there is something to see at once.
    let snapshot = dashboard
        .desk
        .read(Reading::Cached, dashboard.schedule.max_age());
    dashboard.app.start_in(view, &snapshot)?;
    dashboard.show(snapshot);
    let end = dashboard.run(&messages).map_err(|error| {
        let message = format!("the terminal can't be used any more: {error}");
        Error::new(Kind::TerminalFailed, message)
    })?;
    if let End::Signal(signal) = end {
        // Ends the way it would have by itself, so that the caller can tell.
        let _ = emulate_default_handler(signal);
    }
    Ok(())
}

struct Dashboard {
    app: App,
    schedule: Schedule,
    desk: Arc<Desk>,
    sender: Sender<Message>,
    is_checking_rex: bool,
}

impl Dashboard {
    /// Has the terminal until it returns. The threads that are still at work then end
    /// with the process.
    fn run(&mut self, messages: &Receiver<Message>) -> io::Result<End> {
        let signals = Signals::new([SIGHUP, SIGINT, SIGTERM])?;
        let mut screen = Screen::open()?;
        self.listen(signals);
        loop {
            let now = clock::now();
            if let Some(reading) = self.schedule.next_read(now) {
                self.read(reading);
            }
            screen.draw(|frame| draw::draw(frame, &mut self.app, now))?;
            let timeout = if self.app.is_animated() {
                Duration::from_millis(draw::SPINNER_STEP)
            } else {
                TICK
            };
            let first = match messages.recv_timeout(timeout) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => unreachable!("it has a sender itself"),
            };
            for message in [first].into_iter().chain(messages.try_iter()) {
                if let Some(end) = self.handle(message)? {
                    return Ok(end);
                }
            }
        }
    }

    /// Passes on the user's input and the signals.
    fn listen(&self, mut signals: Signals) {
        let sender = self.sender.clone();
        thread::spawn(move || {
            loop {
                let message = event::read().map_or_else(Message::NoInput, Message::Input);
                let is_over = matches!(message, Message::NoInput(_));
                if sender.send(message).is_err() || is_over {
                    return;
                }
            }
        });
        let sender = self.sender.clone();
        thread::spawn(move || {
            for signal in signals.forever() {
                if sender.send(Message::Signal(signal)).is_err() {
                    return;
                }
            }
        });
    }

    fn handle(&mut self, message: Message) -> io::Result<Option<End>> {
        match message {
            Message::Input(event) => return Ok(self.handle_input(event)),
            Message::NoInput(error) => return Err(error),
            Message::Signal(signal) => return Ok(Some(End::Signal(signal))),
            Message::Read(snapshot) => {
                self.schedule.read_ended();
                self.show(snapshot);
            }
            Message::FetchBegan(project) => self.app.fetch_began(project),
            Message::FetchEnded(project) => {
                self.app.fetch_ended(&project);
                self.schedule.cache_changed();
            }
            Message::Refreshed(refresh, failure) => {
                let now = clock::now();
                self.schedule.refresh_ended(&refresh, now);
                // Of the others, the rows and notes say enough.
                if refresh.is_typed()
                    && let Some(failure) = failure
                {
                    self.app.say(failure, now);
                }
            }
            Message::Rex(report) => {
                self.is_checking_rex = false;
                self.app.tabs = report.tabs;
                self.app.lacks_daemon = report.lacks_daemon;
            }
            Message::NoBrowser(reason) => self.app.say(reason, clock::now()),
            Message::Opened(outcome, new_in) => {
                self.schedule.opened(new_in);
                self.app.opened(outcome, clock::now());
            }
            Message::Started(said) => {
                // What the Tracker answered is in the cache now.
                self.schedule.cache_changed();
                self.app.done(said, clock::now());
            }
            Message::NamesFound(names) => self.app.names_found(names),
        }
        Ok(None)
    }

    fn handle_input(&mut self, event: Event) -> Option<End> {
        match event {
            Event::FocusGained => self.schedule.set_focused(true),
            Event::FocusLost => self.schedule.set_focused(false),
            Event::Paste(text) => self.app.paste(&text),
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                // Whatever the terminal says, the user is here.
                self.schedule.set_focused(true);
                let effect = self.app.press(&key, clock::now())?;
                return self.perform(effect);
            }
            Event::Key(_) | Event::Mouse(_) | Event::Resize(..) => {}
        }
        None
    }

    fn perform(&mut self, effect: Effect) -> Option<End> {
        match effect {
            Effect::Quit => return Some(End::Quit),
            Effect::Refresh => {
                if let Some(refresh) = self.schedule.refresh_now() {
                    self.refresh(refresh);
                }
            }
            Effect::ShowEveryIssue(shows) => self.schedule.show_every_issue(shows),
            Effect::Browse(url) => self.work(move |_, sender| {
                if let Err(reason) = browser::open(&url) {
                    let _ = sender.send(Message::NoBrowser(reason));
                }
            }),
            Effect::Open(order) => self.work(move |desk, sender| {
                let (outcome, new_in) = desk.open(order);
                let _ = sender.send(Message::Opened(outcome, new_in));
            }),
            Effect::HandOff(destination, session) => self.work(move |_, sender| {
                let said = actions::hand_off(&destination, Some(&session));
                let _ = sender.send(Message::Opened(Outcome::Over(said), None));
            }),
            Effect::Start(to_start) => self.work(move |desk, sender| {
                let _ = sender.send(Message::Started(desk.start(&to_start)));
            }),
            Effect::Suggest(query) => self.work(move |desk, sender| {
                let _ = sender.send(Message::NamesFound(desk.suggest(query)));
            }),
        }
        None
    }

    fn show(&mut self, snapshot: Snapshot) {
        let Snapshot {
            projects, sources, ..
        } = &snapshot;
        let refresh = self.schedule.next_refresh(projects, sources, clock::now());
        self.app.show(snapshot);
        // Also without the focus, so that a Tab another process recorded shows.
        self.check_rex_and_daemon();
        if let Some(refresh) = refresh {
            self.refresh(refresh);
        }
    }

    fn read(&mut self, reading: Reading) {
        let max_age = self.schedule.max_age();
        self.work(move |desk, sender| {
            let snapshot = desk.read(reading, max_age);
            let _ = sender.send(Message::Read(snapshot));
        });
    }

    fn refresh(&self, refresh: Refresh) {
        self.work(move |desk, sender| {
            let failure = desk.refresh(&refresh, &|progress| {
                let _ = sender.send(match progress {
                    Progress::Began(project) => Message::FetchBegan(project.to_owned()),
                    Progress::Ended(project) => Message::FetchEnded(project.to_owned()),
                });
            });
            let _ = sender.send(Message::Refreshed(refresh, failure));
        });
    }

    /// Asks which of the Tabs shown are open, and whether Rex runs without the daemon.
    fn check_rex_and_daemon(&mut self) {
        if self.is_checking_rex {
            return;
        }
        self.is_checking_rex = true;
        let projects = self.app.snapshot.projects.iter();
        let worktrees = projects.flat_map(|project| &project.worktrees);
        let windows = worktrees.flat_map(|worktree| worktree.tabs.iter().cloned());
        let windows: Vec<String> = windows.collect();
        self.work(move |_, sender| {
            let _ = sender.send(Message::Rex(desk::check_rex_and_daemon(&windows)));
        });
    }

    /// Does something slow in a thread of its own. When its messages can't be sent any
    /// more, the dashboard is over.
    fn work(&self, work: impl FnOnce(&Desk, &Sender<Message>) + Send + 'static) {
        let (desk, sender) = (Arc::clone(&self.desk), self.sender.clone());
        thread::spawn(move || work(&desk, &sender));
    }
}

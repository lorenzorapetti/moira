//! The terminal while the dashboard has it.

use std::fs::File;
use std::io::{self, IsTerminal, Stdout};
use std::os::fd::{AsFd, OwnedFd};
use std::panic;
use std::process;
use std::sync::OnceLock;

use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::prelude::CrosstermBackend;
use ratatui::{Frame, Terminal};
use rustix::stdio::dup2_stderr;

/// Where stderr goes without the dashboard, if that is a terminal.
static STDERR: OnceLock<OwnedFd> = OnceLock::new();

/// Gives the terminal back when it is dropped.
pub struct Screen(Terminal<CrosstermBackend<Stdout>>);

impl Screen {
    /// Warnings on stderr would end up in the middle of it, so they are dropped from
    /// now on.
    pub fn open() -> io::Result<Self> {
        let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        let screen = Self(terminal);
        let report = panic::take_hook();
        // Whichever thread it is, the dashboard can't go on without it.
        panic::set_hook(Box::new(move |panic| {
            restore();
            report(panic);
            process::exit(101);
        }));
        hide_stderr()?;
        enable_raw_mode()?;
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableFocusChange,
            EnableBracketedPaste
        )?;
        Ok(screen)
    }

    pub fn draw(&mut self, draw: impl FnOnce(&mut Frame)) -> io::Result<()> {
        self.0.draw(draw)?;
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
        // Its own hook is for a panic with the dashboard on the screen.
        if !std::thread::panicking() {
            let _ = panic::take_hook();
        }
    }
}

/// Undoes all of `open`. The terminal can be gone, and then there is nothing to undo.
fn restore() {
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        DisableFocusChange,
        LeaveAlternateScreen,
        Show
    );
    let _ = disable_raw_mode();
    if let Some(stderr) = STDERR.get() {
        let _ = dup2_stderr(stderr);
    }
}

fn hide_stderr() -> io::Result<()> {
    let stderr = io::stderr();
    if !stderr.is_terminal() {
        return Ok(());
    }
    let old = stderr.as_fd().try_clone_to_owned()?;
    let nowhere = File::options().write(true).open("/dev/null")?;
    // There is only one dashboard in a process.
    let _ = STDERR.set(old);
    dup2_stderr(&nowhere)?;
    Ok(())
}

//! The dialogs, over the rest of the dashboard.

use std::ops::Range;

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Padding, Paragraph};

use crate::clock::Time;
use crate::dashboard::app::App;
use crate::dashboard::dialog::{Dialog, Field, HooksDialog, SessionDialog, StartDialog};
use crate::dashboard::draw::{
    SELECTED, block, hints_line, key_label, one_line, shorten, spinner, wrap,
};
use crate::keys::Action;

const WIDTH: u16 = 76;
/// What the border and the space next to it take on both sides.
const FRAME: u16 = 4;
/// Before the branch and the Projects.
const LABEL: usize = 9;

/// What is in a dialog.
struct Content {
    title: String,
    above: Vec<Line<'static>>,
    /// To choose from. Only as many are shown as there is room for.
    choices: Vec<Line<'static>>,
    selected: Option<usize>,
    below: Vec<Line<'static>>,
    /// Where the cursor is, in columns and lines of `above`.
    cursor: Option<(usize, u16)>,
}

pub fn draw(frame: &mut Frame, dialog: &Dialog, app: &App, now: Time) {
    let screen = frame.area();
    let width = WIDTH.min(screen.width);
    let inside = usize::from(width.saturating_sub(FRAME));
    let content = match dialog {
        Dialog::Start(start) => start_content(start, app, inside, now),
        Dialog::Hooks(hooks) => hooks_content(hooks, app, inside),
        Dialog::Session(session) => session_content(session, app),
    };
    let Content {
        title,
        above,
        choices,
        selected,
        below,
        cursor,
    } = content;
    let room = usize::from(screen.height.saturating_sub(2));
    let room = room.saturating_sub(above.len() + below.len()).max(1);
    let choices = choices[window(choices.len(), selected, room)].to_vec();
    let lines = [above, choices, below].concat();

    let height = u16::try_from(lines.len() + 2).unwrap_or(u16::MAX);
    let height = height.min(screen.height);
    let area = Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    );
    let block = block()
        .border_style(Style::new().cyan())
        .title(format!(" {title} ").cyan().bold())
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).block(block), area);
    if let Some((column, line)) = cursor {
        let column = u16::try_from(column).unwrap_or(u16::MAX);
        let position = Position::new(inner.x.saturating_add(column), inner.y + line);
        if inner.contains(position) {
            frame.set_cursor_position(position);
        }
    }
}

/// Which of so many choices to show, so that the selected one is among them.
fn window(count: usize, selected: Option<usize>, room: usize) -> Range<usize> {
    let start = (selected.unwrap_or(0) + 1).saturating_sub(room);
    start..count.min(start + room)
}

fn start_content(start: &StartDialog, app: &App, width: usize, now: Time) -> Content {
    let label = |text: &str, field| {
        let label = format!("{text:<LABEL$}");
        if start.field == field && start.projects.len() > 1 {
            label.cyan().bold()
        } else {
            label.dark_gray()
        }
    };
    let mut branch = vec![label("branch", Field::Branch)];
    let mut cursor = None;
    if start.is_waiting() {
        branch.push(format!("{} looking up a name", spinner(now)).dark_gray());
    } else {
        // Its end is what the user needs to see if it is too long.
        let (before, after) = start.branch.parts();
        let before = last_columns(before, width.saturating_sub(LABEL + 1));
        cursor = Some(LABEL + Span::raw(before).width());
        branch.push(format!("{before}{after}").into());
    }
    let cursor = cursor.filter(|_| start.field == Field::Branch);
    let above = vec![
        Line::from(one_line(&start.title)).bold(),
        Line::default(),
        branch.into(),
    ];

    let is_only = start.projects.len() == 1;
    let choices = start.projects.iter().enumerate().map(|(at, place)| {
        let is_chosen = start.chosen == Some(at);
        let first = if at == 0 { "project" } else { "" };
        let path = format!("  {}", shorten(&place.path, app)).dark_gray();
        let mut line = vec![label(first, Field::Project)];
        if !is_only {
            line.push(if is_chosen {
                "● ".cyan()
            } else {
                "○ ".dark_gray()
            });
        }
        line.extend([place.name.clone().into(), path]);
        let line = Line::from(line);
        if is_chosen && start.field == Field::Project {
            line.bg(SELECTED)
        } else {
            line
        }
    });
    let choices: Vec<Line> = choices.collect();

    let mut below = vec![Line::default()];
    if !is_only && start.chosen.is_none() {
        let text = "Several Projects share this Issue: choose the one it is for";
        below.push(Line::from(text).yellow());
    }
    below.extend(start.starts().map(|starts| {
        let text = if starts {
            "It also Starts the Issue"
        } else {
            "The Issue stays as it is, because start_on_open is off"
        };
        Line::from(text).dark_gray()
    }));
    let failure = start.names.as_ref();
    let failure = failure.and_then(|names| names.suggested.failure.as_ref());
    if let Some(error) = failure {
        let text = format!("The Tracker suggested no name: {}", error.message);
        below.extend(lines(&text, width).map(Line::yellow));
    }
    if let Some(problem) = &start.problem {
        below.extend(lines(problem, width).map(Line::red));
    }
    let mut actions = vec![(Action::Confirm, "create")];
    if !is_only {
        actions.push((Action::NextField, "next field"));
    }
    actions.push((Action::Cancel, "cancel"));
    below.extend([Line::default(), keys(app, &actions)]);
    Content {
        title: format!("New Worktree for {}", start.key),
        cursor: cursor.map(|column| (column, 2)),
        above,
        choices,
        selected: start.chosen,
        below,
    }
}

fn hooks_content(dialog: &HooksDialog, app: &App, width: usize) -> Content {
    let text = "Nobody approved these hooks of the Project yet:";
    let mut above = vec![Line::from(text), Line::default()];
    for hook in &dialog.hooks {
        above.extend(lines(&hook.to_string(), width).map(Line::yellow));
    }
    above.push(Line::default());
    let labels = HooksDialog::CHOICES.iter();
    let labels = labels.map(|(label, _)| Line::from(*label)).collect();
    list(
        "Run this Project's hooks?".to_owned(),
        above,
        labels,
        dialog.selected,
        app,
    )
}

fn session_content(dialog: &SessionDialog, app: &App) -> Content {
    let above = vec![
        Line::from("Where its new Tabs open").dark_gray(),
        Line::default(),
    ];
    let labels = dialog.sessions.iter().map(|session| {
        let mut line = Line::from(one_line(&session.label));
        if !session.used_by.is_empty() {
            line.push_span(format!("  used by {}", session.used_by.join(", ")).dark_gray());
        }
        line
    });
    list(
        format!("Session for {}", dialog.project),
        above,
        labels.collect(),
        Some(dialog.selected),
        app,
    )
}

fn list(
    title: String,
    above: Vec<Line<'static>>,
    labels: Vec<Line<'static>>,
    selected: Option<usize>,
    app: &App,
) -> Content {
    let choices = labels.into_iter().enumerate().map(|(at, mut line)| {
        let is_selected = selected == Some(at);
        let sign = if is_selected {
            "▌ ".cyan()
        } else {
            "  ".into()
        };
        line.spans.insert(0, sign);
        if is_selected { line.bg(SELECTED) } else { line }
    });
    let mut below = vec![Line::default()];
    if selected.is_none() {
        below.push(Line::from("Select one of them first").yellow());
    }
    let actions = [(Action::Confirm, "choose"), (Action::Cancel, "cancel")];
    below.push(keys(app, &actions));
    Content {
        title,
        above,
        choices: choices.collect(),
        selected,
        below,
        cursor: None,
    }
}

fn keys(app: &App, actions: &[(Action, &'static str)]) -> Line<'static> {
    let hints = actions.iter().filter_map(|(action, label)| {
        let key = app.dialog_key_of(*action)?;
        Some((key_label(key.as_str()).to_owned(), *label))
    });
    hints_line(hints)
}

fn lines(text: &str, width: usize) -> impl Iterator<Item = Line<'static>> {
    wrap(text, width).into_iter().map(Line::from)
}

/// The end of a text that fits into so many columns.
fn last_columns(text: &str, width: usize) -> &str {
    let mut starts = text.char_indices().map(|(at, _)| &text[at..]);
    let end = starts.find(|end| Span::raw(*end).width() <= width);
    end.unwrap_or_default()
}

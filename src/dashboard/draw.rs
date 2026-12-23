//! How the dashboard looks.

mod dialog;
mod header;
mod pane;
mod table;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::clock::Time;
use crate::config::{self, StateKind};
use crate::dashboard::actions::UPDATED;
use crate::dashboard::app::{App, OpenTabs};
use crate::dashboard::draw::header::views_line;
use crate::forge::{Checks, ChecksState, Mergeability, PrState, PullRequest, Reviews};
use crate::keys::Action;

const SELECTED: Color = Color::Rgb(44, 50, 72);
const GROUP: Color = Color::Rgb(28, 28, 36);
const SPINNER: [char; 8] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧'];
/// How long each picture of the spinner stays.
pub const SPINNER_STEP: Time = 100;
/// How many notes are shown at most.
const NOTES: usize = 4;
const MINUTE: Time = 60 * 1000;
/// Up to this age, something is up to date.
const NEW: Time = 2 * MINUTE;
/// From this age on, something is too old to trust.
const OLD: Time = 10 * MINUTE;

pub fn draw(frame: &mut Frame, app: &mut App, now: Time) {
    let notes = notes(app);
    let mut bottom = messages(app, frame.area(), now);
    if bottom.is_empty() {
        bottom.push(keys_line(app));
    }
    let height = |lines: &[Line]| u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let [search, table, below, keys] = Layout::vertical([
        Constraint::Length(3),
        // Its border, the names of the columns and a row.
        Constraint::Min(5),
        Constraint::Length(height(&notes)),
        Constraint::Length(height(&bottom)),
    ])
    .areas(frame.area());
    draw_search(frame, search, app, now);
    match app.layout {
        config::Layout::Table => table::draw(frame, table, app, now),
        config::Layout::Detail => {
            let [list, pane] =
                Layout::horizontal([Constraint::Percentage(36), Constraint::Percentage(64)])
                    .areas(table);
            table::draw(frame, list, app, now);
            pane::draw(frame, pane, app, now);
        }
    }
    frame.render_widget(Paragraph::new(notes), below);
    frame.render_widget(Paragraph::new(bottom), keys);
    if let Some(open) = &app.flow.dialog {
        dialog::draw(frame, open, app, now);
    }
}

/// What moira does right now, and what the last actions said, in at most half of the
/// screen.
fn messages(app: &App, screen: Rect, now: Time) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(work) = &app.flow.work {
        lines.push(Line::from(format!(" {} {}", spinner(now), work.what)).cyan());
    }
    for said in app.messages(now) {
        let color = if said.is_problem {
            Color::Red
        } else {
            Color::Cyan
        };
        let text = wrap(&said.text, usize::from(screen.width.saturating_sub(4)));
        lines.extend(text.into_iter().enumerate().map(|(at, line)| {
            let sign = if at == 0 { '▸' } else { ' ' };
            Line::from(format!(" {sign} {line}")).fg(color)
        }));
    }
    lines.truncate(usize::from(screen.height / 2));
    lines
}

/// Breaks a text between its words into lines of at most this width.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if Span::raw(&*line).width() + 1 + Span::raw(word).width() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

fn notes(app: &App) -> Vec<Line<'static>> {
    let mut notes = app.notes();
    if notes.len() > NOTES {
        let more = notes.len() - (NOTES - 1);
        notes.truncate(NOTES - 1);
        notes.push(format!("and {more} more"));
    }
    let line = |note: String| Line::from(vec![" ⚠ ".red(), one_line(&note).dark_gray()]);
    let mut lines: Vec<Line> = notes.into_iter().map(line).collect();
    // Never left out, because it says why keys don't work.
    if app.snapshot.is_outdated {
        let banner = format!(" {UPDATED}: until then it can't open or link anything ");
        lines.insert(0, Line::from(banner.black().on_yellow().bold()));
    }
    // Nothing failed, so it looks quieter, and the others don't push it out.
    if app.lacks_daemon {
        let note = "   daemon not running: moira doesn't notice new tabs";
        lines.push(note.dark_gray().into());
    }
    lines
}

/// An error can have several lines.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn block() -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().dark_gray())
}

fn draw_search(frame: &mut Frame, area: Rect, app: &App, now: Time) {
    let freshness = freshness(app, now);
    // Between the corners.
    let room = usize::from(area.width.saturating_sub(2)).saturating_sub(freshness.width());
    let mut block = block()
        .title(views_line(app, room))
        .title(freshness.right_aligned());
    if app.is_searching {
        block = block.border_style(Style::new().yellow());
    }
    let mut line = vec![" / ".yellow().bold()];
    let (before, after) = app.query.parts();
    let cursor = 3 + Span::raw(before).width();
    if app.query.text().is_empty() && !app.is_searching {
        line.push("search projects, branches, issue keys and titles".dark_gray());
    } else {
        line.extend([before.into(), after.into()]);
        if !app.is_searching {
            line.push("   esc clears".dark_gray());
        }
    }
    let line = Line::from(line);
    let inner = block.inner(area);
    if app.is_searching {
        let end = u16::try_from(cursor).unwrap_or(u16::MAX);
        let last = inner.right().saturating_sub(1);
        frame.set_cursor_position(Position::new(
            inner.x.saturating_add(end).min(last),
            inner.y,
        ));
    }
    frame.render_widget(Paragraph::new(line).block(block), area);
}

/// How new all of it is.
fn freshness(app: &App, now: Time) -> Line<'static> {
    let fetching = app.fetching();
    if fetching > 0 {
        return Line::from(format!(" {} fetching {fetching} ", spinner(now))).cyan();
    }
    let failing = app.snapshot.sources.iter();
    let failing = failing.filter(|source| source.error.is_some()).count();
    if failing > 0 {
        let sources = if failing == 1 { "source" } else { "sources" };
        return Line::from(format!(" {failing} {sources} failing ")).red();
    }
    let Some(oldest) = app.refreshes().map(|last| last.at).min() else {
        return Line::default();
    };
    let Some(at) = oldest else {
        return Line::from(" not fetched yet ").dark_gray();
    };
    let age = now.saturating_sub(at);
    if age < NEW {
        return Line::from(" up to date ").dark_gray();
    }
    let text = aged(format!("fetched {} ago", describe_age(age)), age);
    Line::from(vec![" ".into(), text, " ".into()])
}

fn shorten(path: &str, app: &App) -> String {
    let home = app.home.as_deref();
    let below = home.and_then(|home| path.strip_prefix(home)?.strip_prefix('/'));
    below.map_or_else(|| path.to_owned(), |below| format!("~/{below}"))
}

fn start_hint(app: &App) -> Span<'static> {
    let Some(key) = app.key_of(Action::Open) else {
        return "–".dark_gray();
    };
    format!("{} to start", key_label(key.as_str())).dark_gray()
}

fn key_label(key: &str) -> &str {
    match key {
        "enter" => "⏎",
        _ => key,
    }
}

/// Marks what the last refresh couldn't fetch, with how old it is if it ever was.
fn failure_mark(fetched: Option<Time>, now: Time) -> Span<'static> {
    match fetched {
        Some(at) => format!("⚠ {}", describe_age(now.saturating_sub(at))).red(),
        None => "⚠".red(),
    }
}

/// The text with the letters the search found underlined.
fn highlight(text: &str, found: &[usize], style: Style) -> Vec<Span<'static>> {
    let mut spans: Vec<(String, bool)> = Vec::new();
    for (at, character) in text.chars().enumerate() {
        let is_found = found.contains(&at);
        match spans.last_mut() {
            Some((text, last)) if *last == is_found => text.push(character),
            _ => spans.push((character.to_string(), is_found)),
        }
    }
    let underlined = style.add_modifier(Modifier::UNDERLINED);
    spans
        .into_iter()
        .map(|(text, is_found)| Span::styled(text, if is_found { underlined } else { style }))
        .collect()
}

/// Several parts with a space in between.
fn spaced(parts: Vec<Span<'static>>) -> Line<'static> {
    let mut spans = Vec::new();
    for part in parts {
        if !spans.is_empty() {
            spans.push(" ".into());
        }
        spans.push(part);
    }
    Line::from(spans)
}

/// `is_old` is for what wt said some time ago, because it fails now.
fn git_line(git: &crate::wt::GitState, is_old: bool) -> Line<'static> {
    let mut parts = Vec::new();
    if is_old {
        parts.push("old".yellow());
    }
    if git.has_conflicts {
        parts.push("✗conflict".red().bold());
    }
    if let Some(compared) = &git.divergence {
        if compared.ahead > 0 {
            parts.push(format!("↑{}", compared.ahead).green());
        }
        if compared.behind > 0 {
            parts.push(format!("↓{}", compared.behind).yellow());
        }
    }
    match &git.changes {
        None => parts.push("?".dark_gray()),
        Some(changes) if changes.is_any => {
            let mut text = "●".to_owned();
            for (sign, lines) in [('+', changes.added), ('-', changes.deleted)] {
                if lines > 0 {
                    text.push_str(&format!(" {sign}{lines}"));
                }
            }
            parts.push(text.magenta());
        }
        Some(_) if parts.is_empty() => parts.push("clean".dark_gray()),
        Some(_) => {}
    }
    spaced(parts)
}

/// What the user has to act on first.
fn pr_state(pr: &PullRequest) -> Span<'static> {
    match (pr.state, pr.mergeability, pr.reviews) {
        (PrState::Merged, ..) => "merged".magenta(),
        (PrState::Closed, ..) => "closed".dark_gray(),
        (PrState::Open, Mergeability::Conflict, _) => "conflict".red().bold(),
        (PrState::Open, ..) if pr.draft => "draft".dark_gray(),
        (PrState::Open, _, Some(Reviews::ChangesRequested)) => "changes".red(),
        (PrState::Open, _, Some(Reviews::Approved)) => "approved".green(),
        (PrState::Open, _, Some(Reviews::ReviewRequired) | None) => "open".blue(),
    }
}

/// The checks of a PR, which don't matter any more once it is over.
fn current_checks(pr: Option<&PullRequest>) -> Option<&Checks> {
    let pr = pr.filter(|pr| pr.state == PrState::Open)?;
    pr.checks.as_ref()
}

fn checks_sign(state: ChecksState) -> Span<'static> {
    match state {
        ChecksState::Passed => "✓".green(),
        ChecksState::Failed => "✗".red().bold(),
        ChecksState::Pending => "◌".yellow(),
        ChecksState::Cancelled => "⊘".dark_gray(),
    }
}

/// Nothing for a PR without checks, or one that is over.
fn checks_line(pr: Option<&PullRequest>) -> Option<Line<'static>> {
    let checks = current_checks(pr)?;
    let counts = &checks.counts;
    let all = counts.that_matter();
    let count = match checks.state {
        ChecksState::Passed => counts.passed.to_string(),
        ChecksState::Failed => format!("{}/{all}", counts.failed),
        ChecksState::Pending => format!("{}/{all}", all - counts.pending),
        ChecksState::Cancelled => format!("{}/{all}", counts.cancelled),
    };
    let sign = checks_sign(checks.state);
    Some(Span::styled(format!("{} {count}", sign.content), sign.style).into())
}

fn kind_color(kind: StateKind) -> Color {
    match kind {
        StateKind::Open => Color::Blue,
        StateKind::Started => Color::Yellow,
        StateKind::Done => Color::Green,
        StateKind::Cancelled => Color::DarkGray,
    }
}

/// The open Tabs of a Worktree, unless it has none.
fn tabs_line(recorded: &[String], open: &OpenTabs) -> Option<Line<'static>> {
    if recorded.is_empty() {
        return None;
    }
    let tabs = match open {
        OpenTabs::Unasked => "…".dark_gray(),
        OpenTabs::Unknown(_) => "?".yellow(),
        OpenTabs::Known(known) => {
            let is_open = recorded.iter().map(|tab| known.get(tab));
            match is_open
                .clone()
                .filter(|is_open| *is_open == Some(&true))
                .count()
            {
                // One is newer than what Rex was asked.
                0 if is_open.clone().any(|is_open| is_open.is_none()) => "…".dark_gray(),
                0 => return None,
                count => format!("▣ {count}").green(),
            }
        }
    };
    Some(tabs.into())
}

/// Says that there is nothing, where an empty place would be unclear.
fn none() -> Line<'static> {
    "–".dark_gray().into()
}

fn age_line(fetched: Option<Time>, now: Time) -> Line<'static> {
    let Some(at) = fetched else {
        return "never".dark_gray().into();
    };
    let age = now.saturating_sub(at);
    aged(describe_age(age), age).into()
}

/// Shows with the text how far to trust something of this age.
fn aged(text: String, age: Time) -> Span<'static> {
    if age < NEW {
        text.dark_gray()
    } else if age < OLD {
        text.yellow()
    } else {
        format!("⚠ {text}").red()
    }
}

fn describe_age(age: Time) -> String {
    let minutes = age / MINUTE;
    match minutes {
        0 => format!("{}s", age / 1000),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// How long ago something was, in words that stay short for years.
fn ago(age: Time) -> String {
    let days = age / (1440 * MINUTE);
    match days {
        0..14 => format!("{} ago", describe_age(age)),
        14..70 => format!("{}w ago", days / 7),
        // Twelve months of thirty days are short of a year.
        70..360 => format!("{}mo ago", days / 30),
        _ => format!("{}y ago", (days / 365).max(1)),
    }
}

fn spinner(now: Time) -> char {
    let steps = u64::try_from(SPINNER.len()).expect("it is short");
    let step = usize::try_from(now / SPINNER_STEP % steps).expect("it is below the length");
    SPINNER[step]
}

fn keys_line(app: &App) -> Line<'static> {
    let fixed = |keys: &[(&str, &'static str)]| {
        let keys = keys.iter();
        keys.map(|(key, label)| ((*key).to_owned(), *label))
            .collect::<Vec<_>>()
    };
    let hints = if app.is_searching {
        fixed(&[("↑↓", "move"), ("⏎", "keep"), ("ctrl-u", "clear")])
    } else {
        let mut actions = vec![
            (Action::Open, "open"),
            (Action::Start, "start"),
            (Action::Search, "search"),
            (Action::SwitchGrouping, "group"),
            (Action::SwitchLayout, "layout"),
            (Action::SwitchView, "view"),
        ];
        if app.view.shows_issues() {
            let whose = if app.shows_every_issue {
                "mine"
            } else {
                "everybody's"
            };
            actions.extend([
                (Action::ToggleEveryIssue, whose),
                (Action::FilterIssues, "filter"),
            ]);
            if app.has_current_cycle() {
                actions.push((Action::ToggleCurrentCycle, "cycle"));
            }
        }
        actions.extend([
            (Action::OpenPr, "PR"),
            (Action::OpenIssue, "issue"),
            (Action::Refresh, "refresh"),
            (Action::Quit, "quit"),
        ]);
        let key = |(action, label)| {
            let key = app.key_of(action)?;
            Some((key_label(key.as_str()).to_owned(), label))
        };
        actions.into_iter().filter_map(key).collect()
    };
    hints_line(hints)
}

/// Keys, each with what it does.
fn hints_line(hints: impl IntoIterator<Item = (String, &'static str)>) -> Line<'static> {
    let hints = hints.into_iter().flat_map(|(key, label)| {
        [
            format!(" {key} ").black().on_gray().bold(),
            format!(" {label}  ").dark_gray(),
        ]
    });
    hints.collect()
}

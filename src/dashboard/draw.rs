//! How the dashboard looks.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, HighlightSpacing, Paragraph, Row, Table, TableState};

use crate::clock::Time;
use crate::config::StateKind;
use crate::dashboard::app::{App, Group, Grouping, OpenTabs, Shown, Title};
use crate::forge::{ChecksState, Mergeability, PrState, PullRequest, Reviews};
use crate::keys::Action;
use crate::list::{self, PrLookup};
use crate::project;

const SELECTED: Color = Color::Rgb(44, 50, 72);
const GROUP: Color = Color::Rgb(28, 28, 36);
const SPINNER: [char; 8] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧'];
/// How long each picture of the spinner stays.
pub const SPINNER_STEP: Time = 100;
/// A column of the table.
#[derive(Clone, Copy)]
enum Column {
    Worktree,
    Project,
    Git,
    Pr,
    Checks,
    Issue,
    Tabs,
    Fetched,
}

/// How many notes are shown at most.
const NOTES: usize = 4;
/// From this width on, there is room for everything.
const WIDE: u16 = 110;

const MINUTE: Time = 60 * 1000;
/// Up to this age, something is up to date.
const NEW: Time = 2 * MINUTE;
/// From this age on, something is too old to trust.
const OLD: Time = 10 * MINUTE;

pub fn draw(frame: &mut Frame, app: &mut App, now: Time) {
    let notes = notes(app);
    let height = u16::try_from(notes.len()).unwrap_or(u16::MAX);
    let [search, table, below, keys] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(height),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_search(frame, search, app, now);
    draw_worktrees(frame, table, app, now);
    frame.render_widget(Paragraph::new(notes), below);
    let line = match app.message(now) {
        Some(message) => Line::from(format!(" ▸ {message}")).cyan(),
        None => keys_line(app),
    };
    frame.render_widget(Paragraph::new(line), keys);
}

fn notes(app: &App) -> Vec<Line<'static>> {
    let mut notes = app.notes();
    if notes.len() > NOTES {
        let more = notes.len() - (NOTES - 1);
        notes.truncate(NOTES - 1);
        notes.push(format!("and {more} more"));
    }
    let line = |note: String| {
        // An error can have several lines.
        let note = note.split_whitespace().collect::<Vec<_>>().join(" ");
        Line::from(vec![" ⚠ ".red(), note.dark_gray()])
    };
    notes.into_iter().map(line).collect()
}

fn block() -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().dark_gray())
}

fn draw_search(frame: &mut Frame, area: Rect, app: &App, now: Time) {
    let groups = app.groups();
    let count: usize = groups.iter().map(|group| group.worktrees.len()).sum();
    let title = Line::from(vec![
        " ".into(),
        format!(" Worktrees {count} ").black().on_cyan().bold(),
        " ".into(),
    ]);
    let mut block = block()
        .title(title)
        .title(freshness(app, now).right_aligned());
    if app.is_searching {
        block = block.border_style(Style::new().yellow());
    }
    let mut line = vec![" / ".yellow().bold()];
    if app.query.is_empty() && !app.is_searching {
        line.push("search projects, branches, issue keys and titles".dark_gray());
    } else {
        line.push(app.query.as_str().into());
        if !app.is_searching {
            line.push("   esc clears".dark_gray());
        }
    }
    let line = Line::from(line);
    let inner = block.inner(area);
    if app.is_searching {
        let end = u16::try_from(line.width()).unwrap_or(u16::MAX);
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

fn draw_worktrees(frame: &mut Frame, area: Rect, app: &mut App, now: Time) {
    let groups = app.groups();
    let block = block();
    let inner = block.inner(area);
    if groups.is_empty() {
        frame.render_widget(Paragraph::new(nothing(app)).block(block), area);
        return;
    }
    let by_category = app.grouping == Grouping::Category;
    let is_wide = area.width >= WIDE;
    let mut columns = vec![
        (Column::Worktree, Constraint::Fill(3)),
        // In a narrow one the counts of lines are cut off first.
        (
            Column::Git,
            Constraint::Length(if is_wide { 28 } else { 20 }),
        ),
        (
            Column::Pr,
            Constraint::Length(if is_wide { 18 } else { 14 }),
        ),
        (Column::Checks, Constraint::Length(7)),
        (Column::Issue, Constraint::Fill(4)),
        (Column::Tabs, Constraint::Length(4)),
        (Column::Fetched, Constraint::Length(7)),
    ];
    if by_category {
        let names = app.snapshot.projects.iter().map(|row| &row.name);
        let width = names.map(|name| Line::from(name.as_str()).width()).max();
        let width = width.unwrap_or(0).clamp(7, if is_wide { 20 } else { 10 });
        let width = u16::try_from(width).expect("it is at most 20");
        columns.insert(1, (Column::Project, Constraint::Length(width)));
    }

    let mut rows = Vec::new();
    let mut titles = Vec::new();
    let mut selected = None;
    for group in &groups {
        titles.push((rows.len(), title(group, app.home.as_deref())));
        rows.push(Row::new([""]).style(Style::new().bg(GROUP)));
        for shown in &group.worktrees {
            if app.is_selected(shown.worktree) {
                selected = Some(rows.len());
            }
            let cells = columns
                .iter()
                .map(|(column, _)| column.cell(app, shown, now));
            rows.push(Row::new(cells));
        }
    }
    let count = rows.len();
    // The header takes the first line.
    let height = usize::from(inner.height.saturating_sub(1));
    let offset = scroll(app.scrolled, selected, count, height, |line| {
        titles.iter().any(|(at, _)| *at == line)
    });
    let header = Row::new(columns.iter().map(|(column, _)| column.name()));
    let table = Table::new(rows, columns.iter().map(|(_, width)| *width))
        .header(header.style(Style::new().dark_gray().bold()))
        .row_highlight_style(Style::new().bg(SELECTED))
        .highlight_symbol(Line::from("▌").cyan())
        .highlight_spacing(HighlightSpacing::Always)
        .block(block);
    let mut state = TableState::new()
        .with_offset(offset)
        .with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
    // Over the table, because its cells can't span columns.
    for (at, title) in titles {
        let line = at.checked_sub(state.offset()).filter(|line| *line < height);
        if let Some(line) = line.and_then(|line| u16::try_from(line).ok()) {
            let area = Rect::new(inner.x + 1, inner.y + 1 + line, inner.width - 1, 1);
            frame.render_widget(Paragraph::new(title), area);
        }
    }
    app.scrolled = state.offset();
}

/// How many lines to leave out at the top, so that the selected one is shown, with the
/// title of its group if it is right above.
fn scroll(
    old: usize,
    selected: Option<usize>,
    count: usize,
    height: usize,
    is_title: impl Fn(usize) -> bool,
) -> usize {
    let mut offset = old.min(count.saturating_sub(height));
    if let Some(selected) = selected {
        offset = offset.max((selected + 1).saturating_sub(height));
        let has_title = height > 1 && selected.checked_sub(1).is_some_and(is_title);
        offset = offset.min(selected - usize::from(has_title));
    }
    offset
}

/// What to say without any row.
fn nothing(app: &App) -> Line<'static> {
    let text = if !app.query.trim().is_empty() {
        "Nothing matches"
    } else if app.snapshot.projects.is_empty() {
        project::NONE_YET
    } else {
        "No Worktrees yet. Make one with `moira open <key or branch>`."
    };
    Line::from(format!(" {text}")).dark_gray()
}

fn title(group: &Group, home: Option<&str>) -> Line<'static> {
    let count = group.worktrees.len();
    let worktrees = match count {
        1 => "1 worktree".to_owned(),
        _ => format!("{count} worktrees"),
    };
    let (name, details) = match &group.title {
        Title::Project(project) => {
            let shown = group.worktrees.iter();
            let found: Vec<usize> = shown.flat_map(|shown| shown.matches[0].clone()).collect();
            let mut name = vec!["▾ ".cyan().bold()];
            name.extend(highlight(&project.name, &found, Style::new().cyan().bold()));
            let mut details = vec![shorten(&project.path, home)];
            if project.missing {
                name.extend([format!("  {} · ", details[0]).dark_gray(), "missing".red()]);
                return Line::from(name);
            }
            details.push(worktrees);
            if !project.unmanaged.is_empty() {
                details.push(format!("{} unmanaged", project.unmanaged.len()));
            }
            (name, details.join(" · "))
        }
        Title::Category(category) => {
            let name = format!("● {}", category.name.as_str());
            let name = name.fg(kind_color(category.kind)).bold();
            (vec![name], worktrees)
        }
        Title::UnknownCategory => (vec!["○ State unknown".dark_gray().bold()], worktrees),
        Title::NoIssue => (vec!["○ No issue".dark_gray().bold()], worktrees),
    };
    let mut line = name;
    line.push(format!("  {details}").dark_gray());
    Line::from(line)
}

fn shorten(path: &str, home: Option<&str>) -> String {
    let below = home.and_then(|home| path.strip_prefix(home)?.strip_prefix('/'));
    below.map_or_else(|| path.to_owned(), |below| format!("~/{below}"))
}

impl Column {
    fn name(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Project => "project",
            Self::Git => "git",
            Self::Pr => "PR",
            Self::Checks => "checks",
            Self::Issue => "issue",
            Self::Tabs => "tabs",
            Self::Fetched => "fetched",
        }
    }

    fn cell(self, app: &App, shown: &Shown, now: Time) -> Line<'static> {
        let Shown {
            project,
            worktree,
            matches: [in_name, in_branch, in_key, in_title],
        } = shown;
        let pr = worktree.pr.as_ref();
        match self {
            Self::Worktree => highlight(&worktree.branch, in_branch, Style::new()).into(),
            Self::Project => highlight(&project.name, in_name, Style::new().dark_gray()).into(),
            Self::Git => git_line(&worktree.git, project.old),
            Self::Pr => {
                let mark = failure_mark(worktree.pr_fetched, now);
                pr_line(pr, &worktree.pr_lookup, mark)
            }
            Self::Checks => checks_line(pr),
            Self::Issue => {
                let Some(issue) = &worktree.issue else {
                    return "–".dark_gray().into();
                };
                let tracker = project.tracker.as_ref();
                let missed = tracker.filter(|last| last.has_missed(issue.fetched));
                let mark = missed.map(|_| failure_mark(issue.fetched, now));
                let by_category = app.grouping == Grouping::Category;
                issue_line(issue, by_category, mark, in_key, in_title)
            }
            Self::Tabs => tabs_line(&worktree.tabs, &app.tabs),
            Self::Fetched => fetched_line(app, shown, now),
        }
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

/// The mark is for a PR that couldn't be looked up again.
fn pr_line(
    pr: Option<&PullRequest>,
    lookup: &PrLookup,
    failure_mark: Span<'static>,
) -> Line<'static> {
    let has_failed = matches!(lookup, PrLookup::Failed { .. });
    let Some(pr) = pr else {
        return match lookup {
            PrLookup::Failed { .. } => "⚠ unknown".red().into(),
            PrLookup::Never => "not fetched".dark_gray().into(),
            PrLookup::Done => "–".dark_gray().into(),
            PrLookup::NoForge => Line::default(),
        };
    };
    // What the user has to act on first.
    let state = match (pr.state, pr.mergeability, pr.reviews) {
        (PrState::Merged, ..) => "merged".magenta(),
        (PrState::Closed, ..) => "closed".dark_gray(),
        (PrState::Open, Mergeability::Conflict, _) => "conflict".red().bold(),
        (PrState::Open, ..) if pr.draft => "draft".dark_gray(),
        (PrState::Open, _, Some(Reviews::ChangesRequested)) => "changes".red(),
        (PrState::Open, _, Some(Reviews::Approved)) => "approved".green(),
        (PrState::Open, _, Some(Reviews::ReviewRequired) | None) => "open".blue(),
    };
    let mut parts = vec![format!("#{}", pr.number).into(), state];
    if has_failed {
        parts.push(failure_mark);
    }
    spaced(parts)
}

/// The checks don't matter any more once the PR is over.
fn checks_line(pr: Option<&PullRequest>) -> Line<'static> {
    let Some(pr) = pr.filter(|pr| pr.state == PrState::Open) else {
        return Line::default();
    };
    let Some(checks) = &pr.checks else {
        return "–".dark_gray().into();
    };
    let counts = &checks.counts;
    let all = counts.that_matter();
    match checks.state {
        ChecksState::Passed => format!("✓ {}", counts.passed).green(),
        ChecksState::Failed => format!("✗ {}/{all}", counts.failed).red().bold(),
        ChecksState::Pending => format!("◌ {}/{all}", all - counts.pending).yellow(),
        ChecksState::Cancelled => format!("⊘ {}/{all}", counts.cancelled).dark_gray(),
    }
    .into()
}

fn issue_line(
    issue: &list::Issue,
    by_category: bool,
    failure_mark: Option<Span<'static>>,
    in_key: &[usize],
    in_title: &[usize],
) -> Line<'static> {
    let mut spans = Vec::new();
    let mut style = Style::new().bold();
    if issue.guess {
        spans.push("~".dark_gray());
        style = Style::new().italic();
    }
    spans.extend(highlight(&issue.key, in_key, style));
    let mut add = |span: Span<'static>| spans.extend([" ".into(), span]);
    if let Some(mark) = failure_mark {
        add(mark);
    }
    if issue.shared {
        add("shared".yellow());
    }
    if let Some(details) = &issue.details {
        // The title of the group says it already, unless the Tracker has its own name.
        let is_same = details.is_state_named_like_category();
        if !(by_category && is_same) {
            add(details.state.clone().fg(kind_color(details.kind)));
        }
        spans.push(" ".into());
        spans.extend(highlight(&details.title, in_title, Style::new()));
    } else if issue.error.is_some() {
        add("not found".yellow());
    }
    Line::from(spans)
}

fn kind_color(kind: StateKind) -> Color {
    match kind {
        StateKind::Open => Color::Blue,
        StateKind::Started => Color::Yellow,
        StateKind::Done => Color::Green,
        StateKind::Cancelled => Color::DarkGray,
    }
}

fn tabs_line(recorded: &[String], open: &OpenTabs) -> Line<'static> {
    if recorded.is_empty() {
        return "–".dark_gray().into();
    }
    match open {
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
                0 => "–".dark_gray(),
                count => format!("▣ {count}").green(),
            }
        }
    }
    .into()
}

/// How old the oldest is that was fetched for the row.
fn fetched_line(app: &App, shown: &Shown, now: Time) -> Line<'static> {
    let Shown {
        project, worktree, ..
    } = shown;
    if app.is_fetching(project) {
        return spinner(now).to_string().cyan().into();
    }
    // A Tracker has nothing to do with a row without an Issue.
    let tracker = project.tracker.as_ref().zip(worktree.issue.as_ref());
    let tracker = tracker.map(|(last, issue)| {
        let has_missed = last.has_missed(issue.fetched);
        (last, has_missed, issue.fetched)
    });
    let forge = project.forge.as_ref().map(|last| {
        let has_missed = last.error.is_some() && !matches!(worktree.pr_lookup, PrLookup::Done);
        (last, has_missed, worktree.pr_fetched)
    });
    // What a source couldn't fetch says so in its own column, with its age, and doesn't
    // make the rest look old.
    let (mut healthy, mut missed) = (Vec::new(), Vec::new());
    for (last, has_missed, fetched) in tracker.into_iter().chain(forge) {
        if has_missed {
            missed.push(fetched);
        } else {
            healthy.push(last.at);
        }
    }
    let oldest = healthy.into_iter().min();
    let Some(oldest) = oldest.or_else(|| missed.into_iter().min()) else {
        return Line::default();
    };
    let Some(at) = oldest else {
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
        let actions = [
            (Action::Search, "search"),
            (Action::SwitchGrouping, "group"),
            (Action::SwitchLayout, "layout"),
            (Action::SwitchView, "view"),
            (Action::Refresh, "refresh"),
            (Action::Quit, "quit"),
        ];
        let key = |(action, label)| Some((app.key_of(action)?.as_str().to_owned(), label));
        actions.into_iter().filter_map(key).collect()
    };
    let hints = hints.into_iter().flat_map(|(key, label)| {
        [
            format!(" {key} ").black().on_gray().bold(),
            format!(" {label}  ").dark_gray(),
        ]
    });
    hints.collect()
}

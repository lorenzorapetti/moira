//! How the dashboard looks.

mod dialog;
mod header;
mod pane;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, HighlightSpacing, Paragraph, Row, Table, TableState};

use crate::clock::Time;
use crate::config::{self, StateKind};
use crate::dashboard::actions::UPDATED;
use crate::dashboard::app::{App, Group, Grouping, IssueFilter, OpenTabs, Title, View};
use crate::dashboard::draw::header::views_line;
use crate::dashboard::shown::{Item, Shown, names};
use crate::forge::{Checks, ChecksState, Mergeability, PrState, PullRequest, Reviews};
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
    /// A bit of everything, for the list next to the pane.
    Summary,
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
    let mut bottom = messages(app, frame.area(), now);
    if bottom.is_empty() {
        bottom.push(keys_line(app));
    }
    let height = |lines: &[Line]| u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let [search, table, below, keys] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(height(&notes)),
        Constraint::Length(height(&bottom)),
    ])
    .areas(frame.area());
    draw_search(frame, search, app, now);
    match app.layout {
        config::Layout::Table => draw_table(frame, table, app, now),
        config::Layout::Detail => {
            let [list, pane] =
                Layout::horizontal([Constraint::Percentage(36), Constraint::Percentage(64)])
                    .areas(table);
            draw_table(frame, list, app, now);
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

/// The columns of a table this wide.
fn columns(app: &App, table: u16) -> Vec<(Column, Constraint)> {
    if matches!(app.layout, config::Layout::Detail) {
        return vec![(Column::Summary, Constraint::Fill(1))];
    }
    let is_wide = table >= WIDE;
    let pr = Constraint::Length(if is_wide { 18 } else { 14 });
    let mut columns = match app.view {
        View::Worktrees => vec![
            (Column::Worktree, Constraint::Fill(3)),
            // In a narrow one the counts of lines are cut off first.
            (
                Column::Git,
                Constraint::Length(if is_wide { 28 } else { 16 }),
            ),
            (Column::Pr, pr),
            (Column::Checks, Constraint::Length(7)),
            (Column::Issue, Constraint::Fill(4)),
        ],
        View::Tracker(_) => vec![
            (Column::Issue, Constraint::Fill(4)),
            (Column::Worktree, Constraint::Fill(3)),
            (Column::Pr, pr),
            (Column::Checks, Constraint::Length(7)),
        ],
    };
    columns.extend([
        (Column::Tabs, Constraint::Length(4)),
        (Column::Fetched, Constraint::Length(7)),
    ]);
    if app.grouping() == Grouping::State {
        let names = app.snapshot.projects.iter().map(|row| &row.name);
        let width = names.map(|name| Line::from(name.as_str()).width()).max();
        // Room for the name of the column, or for "3 Projects".
        let least = if app.view.shows_issues() { 10 } else { 7 };
        let width = width
            .unwrap_or(0)
            .clamp(least, if is_wide { 20 } else { 10 });
        let width = u16::try_from(width).expect("it is at most 20");
        columns.insert(1, (Column::Project, Constraint::Length(width)));
    }
    columns
}

fn draw_table(frame: &mut Frame, area: Rect, app: &mut App, now: Time) {
    let groups = app.groups();
    let block = block();
    let inner = block.inner(area);
    if groups.is_empty() {
        frame.render_widget(Paragraph::new(nothing(app)).block(block), area);
        return;
    }
    let columns = columns(app, area.width);
    let mut rows = Vec::new();
    let mut titles = Vec::new();
    let mut selected = None;
    for group in &groups {
        titles.push((rows.len(), title(group, app)));
        rows.push(Row::new([""]).style(Style::new().bg(GROUP)));
        for shown in &group.rows {
            if app.is_selected(shown) {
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
    let offset = scroll(app.scrolled(), selected, count, height, |line| {
        titles.iter().any(|(at, _)| *at == line)
    });
    let header = Row::new(columns.iter().map(|(column, _)| column.name(&app.view)));
    let table = Table::new(rows, columns.iter().map(|(_, width)| *width))
        .header(header.style(Style::new().dark_gray().bold()))
        .column_spacing(2)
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
    app.set_scrolled(state.offset());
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
    let text = if !app.query.text().trim().is_empty() {
        "Nothing matches"
    } else if app.snapshot.projects.is_empty() {
        project::NONE_YET
    } else if app.view == View::Worktrees {
        "No Worktrees yet. Make one with `moira open <key or branch>`."
    } else if app.issue_filter != IssueFilter::All || app.shows_current_cycle() {
        "No Issues with this filter"
    } else {
        "No open Issues"
    };
    Line::from(format!(" {text}")).dark_gray()
}

fn title(group: &Group, app: &App) -> Line<'static> {
    let count = group.rows.len();
    let what = match app.view {
        View::Worktrees => "worktree",
        View::Tracker(_) => "issue",
    };
    let count = format!("{count} {what}{}", if count == 1 { "" } else { "s" });
    // In the names of the Projects.
    let found = group.rows.iter().flat_map(|shown| shown.matches[0].clone());
    let found: Vec<usize> = found.collect();
    let (name, details) = match &group.title {
        Title::Project(project) => {
            let mut name = vec!["▾ ".cyan().bold()];
            name.extend(highlight(&project.name, &found, Style::new().cyan().bold()));
            let mut details = vec![shorten(&project.path, app)];
            if project.missing {
                name.extend([format!("  {} · ", details[0]).dark_gray(), "missing".red()]);
                return Line::from(name);
            }
            details.push(count);
            if app.view == View::Worktrees && !project.unmanaged.is_empty() {
                details.push(format!("{} unmanaged", project.unmanaged.len()));
            }
            (name, details.join(" · "))
        }
        Title::Projects(projects) => {
            let mut name = vec!["▾ ".cyan().bold()];
            name.extend(highlight(
                &names(projects),
                &found,
                Style::new().cyan().bold(),
            ));
            (name, format!("{count} for any of them"))
        }
        Title::Category(category) => {
            let name = state_title(category.name.as_str(), category.kind);
            (vec![name], count)
        }
        Title::State(state) => (vec![state_title(state.name, state.kind)], count),
        Title::UnknownCategory => (vec!["○ State unknown".dark_gray().bold()], count),
        Title::NoIssue => (vec!["○ No issue".dark_gray().bold()], count),
    };
    let mut line = name;
    line.push(format!("  {details}").dark_gray());
    Line::from(line)
}

fn state_title(name: &str, kind: StateKind) -> Span<'static> {
    format!("● {name}").fg(kind_color(kind)).bold()
}

fn shorten(path: &str, app: &App) -> String {
    let home = app.home.as_deref();
    let below = home.and_then(|home| path.strip_prefix(home)?.strip_prefix('/'));
    below.map_or_else(|| path.to_owned(), |below| format!("~/{below}"))
}

impl Column {
    fn name(self, view: &View) -> &'static str {
        match self {
            Self::Summary if *view == View::Worktrees => "worktree",
            Self::Summary => "issue",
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
        let [_, in_branch, ..] = &shown.matches;
        let project = shown.project();
        let worktree = shown.worktree();
        match self {
            Self::Worktree => worktree_line(app, shown),
            Self::Project => projects_line(shown),
            Self::Git => worktree.map_or_else(Line::default, |worktree| {
                git_line(&worktree.git, project.old)
            }),
            Self::Pr => worktree.map_or_else(Line::default, |worktree| {
                let has_missed = project.has_missed_pr(worktree);
                let mark = has_missed.then(|| failure_mark(worktree.pr_fetched, now));
                pr_line(worktree.pr.as_ref(), &worktree.pr_lookup, mark)
            }),
            Self::Checks => checks_line(worktree.and_then(|worktree| worktree.pr.as_ref())),
            Self::Issue => issue_line(app, shown, now),
            Self::Tabs => worktree.map_or_else(Line::default, |worktree| {
                tabs_line(&worktree.tabs, &app.tabs)
            }),
            Self::Fetched => fetched_line(app, shown, now),
            Self::Summary => {
                let mut line = match &shown.item {
                    Item::Worktree(worktree) => {
                        Line::from(highlight(&worktree.branch, in_branch, Style::new()))
                    }
                    Item::Issue { .. } => issue_line(app, shown, now),
                };
                if app.grouping() == Grouping::State {
                    line.spans.insert(0, " ".into());
                    line.spans.splice(0..0, projects_line(shown).spans);
                }
                let marks = marks(app, shown, now);
                // Before the title of an Issue, which can be cut off.
                let at = match &shown.item {
                    Item::Worktree(_) => line.spans.len(),
                    Item::Issue { .. } => 0,
                };
                line.spans.splice(at..at, marks);
                line
            }
        }
    }
}

/// The Project of a row, or how many it could be for: their names don't fit.
fn projects_line(shown: &Shown) -> Line<'static> {
    let style = Style::new().dark_gray();
    match &shown.projects[..] {
        [project] => highlight(&project.name, &shown.matches[0], style).into(),
        projects => Span::styled(format!("{} Projects", projects.len()), style).into(),
    }
}

/// The branch of a row, or how to get a Worktree for an Issue without one.
fn worktree_line(app: &App, shown: &Shown) -> Line<'static> {
    let [_, in_branch, ..] = &shown.matches;
    let branch = |worktree: &list::Worktree| highlight(&worktree.branch, in_branch, Style::new());
    match &shown.item {
        Item::Worktree(worktree) => branch(worktree).into(),
        Item::Issue { .. } => {
            let Some(first) = shown.worktree() else {
                return start_hint(app).into();
            };
            let more = shown.item.more_worktrees();
            let mut spans = branch(first);
            if !more.is_empty() {
                spans.push(format!(" +{}", more.len()).yellow());
            }
            spans.into()
        }
    }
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

/// What needs attention about a row of the list next to the pane, each with a space on
/// the side of the text.
fn marks(app: &App, shown: &Shown, now: Time) -> Vec<Span<'static>> {
    let is_issue = matches!(shown.item, Item::Issue { .. });
    let mut marks: Vec<Span> = Vec::new();
    if app.is_fetching_for(shown) {
        marks.push(spinner(now).to_string().cyan());
    }
    if let Some(worktree) = shown.worktree() {
        let changes = worktree.git.changes.as_ref();
        if worktree.git.has_conflicts {
            marks.push("✗".red().bold());
        } else if changes.is_some_and(|changes| changes.is_any) {
            marks.push("●".magenta());
        }
        if is_issue {
            marks.push("⎇".cyan());
        }
        marks.extend(current_checks(worktree.pr.as_ref()).map(|checks| checks_sign(checks.state)));
    }
    // Those of an Issue are before its text.
    marks
        .into_iter()
        .flat_map(|mark| {
            if is_issue {
                [mark, " ".into()]
            } else {
                [" ".into(), mark]
            }
        })
        .collect()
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
    failure_mark: Option<Span<'static>>,
) -> Line<'static> {
    let Some(pr) = pr else {
        return match lookup {
            PrLookup::Failed { .. } => "⚠ unknown".red().into(),
            PrLookup::Never => "not fetched".dark_gray().into(),
            PrLookup::Done => "–".dark_gray().into(),
            PrLookup::NoForge => Line::default(),
        };
    };
    let mut parts = vec![format!("#{}", pr.number).into(), pr_state(pr)];
    parts.extend(failure_mark);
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

fn checks_line(pr: Option<&PullRequest>) -> Line<'static> {
    let Some(checks) = current_checks(pr) else {
        let is_open = pr.is_some_and(|pr| pr.state == PrState::Open);
        return if is_open {
            "–".dark_gray().into()
        } else {
            Line::default()
        };
    };
    let counts = &checks.counts;
    let all = counts.that_matter();
    let count = match checks.state {
        ChecksState::Passed => counts.passed.to_string(),
        ChecksState::Failed => format!("{}/{all}", counts.failed),
        ChecksState::Pending => format!("{}/{all}", all - counts.pending),
        ChecksState::Cancelled => format!("{}/{all}", counts.cancelled),
    };
    let sign = checks_sign(checks.state);
    Span::styled(format!("{} {count}", sign.content), sign.style).into()
}

fn issue_line(app: &App, shown: &Shown, now: Time) -> Line<'static> {
    let [_, _, in_key, in_title] = &shown.matches;
    let mut spans = Vec::new();
    let details = match &shown.item {
        Item::Issue { key, details, .. } => {
            spans.extend(highlight(key, in_key, Style::new().bold()));
            *details
        }
        Item::Worktree(worktree) => {
            let Some(issue) = &worktree.issue else {
                return "–".dark_gray().into();
            };
            let mut style = Style::new().bold();
            if issue.guess {
                spans.push("~".dark_gray());
                style = Style::new().italic();
            }
            spans.extend(highlight(&issue.key, in_key, style));
            let mut add = |span: Span<'static>| spans.extend([" ".into(), span]);
            if shown.project().has_missed_issue(issue) {
                add(failure_mark(issue.fetched, now));
            }
            if issue.shared {
                add("shared".yellow());
            }
            let Some(details) = &issue.details else {
                if issue.error.is_some() {
                    add("not found".yellow());
                }
                return Line::from(spans);
            };
            details
        }
    };
    // The title of the group says it already, unless that is a State category and the
    // Tracker has its own name.
    let is_said = app.grouping() == Grouping::State
        && (app.view.shows_issues() || details.is_state_named_like_category());
    if !is_said {
        let state = details.state.clone().fg(kind_color(details.kind));
        spans.extend([" ".into(), state]);
    }
    spans.push(" ".into());
    spans.extend(highlight(&details.title, in_title, Style::new()));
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
    let project = shown.project();
    if app.is_fetching_for(shown) {
        return spinner(now).to_string().cyan().into();
    }
    let worktree = match &shown.item {
        Item::Worktree(worktree) => worktree,
        Item::Issue { fetched, .. } => return age_line(*fetched, now),
    };
    // A Tracker has nothing to do with a row without an Issue.
    let tracker = project.tracker.as_ref().zip(worktree.issue.as_ref());
    let tracker =
        tracker.map(|(last, issue)| (last, project.has_missed_issue(issue), issue.fetched));
    let forge = project.forge.as_ref();
    let forge = forge.map(|last| (last, project.has_missed_pr(worktree), worktree.pr_fetched));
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
    age_line(oldest, now)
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

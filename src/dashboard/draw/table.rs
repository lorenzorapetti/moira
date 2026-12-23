//! The rows of the dashboard under the names of their columns: two lines each in the
//! table layout, and one in the list next to the pane.

use std::ops::Range;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::clock::Time;
use crate::config::{self, StateKind};
use crate::dashboard::app::{App, Group, Grouping, IssueFilter, Title, View};
use crate::dashboard::draw::{
    GROUP, OLD, SELECTED, age_line, ago, block, checks_line, checks_sign, current_checks,
    failure_mark, git_line, highlight, kind_color, pr_state, shorten, spaced, spinner, start_hint,
    tabs_line,
};
use crate::dashboard::shown::{Item, Shown, names};
use crate::list::{Details, Issue, PrLookup, Worktree};
use crate::project;
use crate::tracker::Priority;

/// The room between two columns.
const GAP: usize = 3;
/// The room before the first column of the table layout, for the mark of the selection.
const MARGIN: usize = 2;
const PR_WIDTH: usize = 14;
const TABS_WIDTH: usize = 6;
const PRIORITY_WIDTH: usize = 10;
const LABELS_WIDTH: usize = 14;
/// From this many columns on, there is room for the labels.
const WIDTH_WITH_LABELS: usize = 110;

/// A column of the table layout. Each holds two facts that belong together, one above
/// the other.
#[derive(Clone, Copy)]
enum Column {
    Worktree,
    Issue,
    /// With the last update, only in the views of Issues.
    Priority,
    /// With the assignees, only in the views of Issues that are wide enough.
    Labels,
    Pr,
    Tabs,
}

/// How the rows look.
enum Look {
    /// One line with a bit of everything, for the list next to the pane.
    List,
    /// Two lines, in columns of these widths.
    Table(Vec<(Column, usize)>),
}

/// The lines of the selected row among all of them.
struct Selected {
    lines: Range<usize>,
    /// The line of the title of its group, if that is right above.
    title: Option<usize>,
}

pub fn draw(frame: &mut Frame, area: Rect, app: &mut App, now: Time) {
    let groups = app.groups();
    let block = block();
    let inner = block.inner(area);
    if groups.is_empty() {
        frame.render_widget(Paragraph::new(nothing(app)).block(block), area);
        return;
    }
    frame.render_widget(block, area);
    let look = Look::of(app, usize::from(inner.width));
    let mut lines = Vec::new();
    let mut selected = None;
    for group in &groups {
        let title_at = lines.len();
        let mut line = title(group, app);
        line.spans.insert(0, " ".into());
        lines.push(line.style(Style::new().bg(GROUP)));
        for (at, shown) in group.rows.iter().enumerate() {
            let is_selected = app.is_selected(shown);
            let start = lines.len();
            lines.extend(look.row(app, shown, now, is_selected));
            if is_selected {
                selected = Some(Selected {
                    lines: start..lines.len(),
                    title: (at == 0).then_some(title_at),
                });
            }
        }
    }
    // The names of the columns stay while the rows scroll.
    let [header, rows] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
    let style = Style::new().dark_gray().bold();
    frame.render_widget(look.names(&app.view).style(style), header);
    let offset = scroll(
        app.scrolled(),
        selected.as_ref(),
        lines.len(),
        usize::from(rows.height),
    );
    app.set_scrolled(offset);
    for (line, y) in lines
        .into_iter()
        .skip(offset)
        .zip(rows.top()..rows.bottom())
    {
        let area = Rect::new(rows.x, y, rows.width, 1);
        // So that a background goes all the way.
        frame.buffer_mut().set_style(area, line.style);
        frame.render_widget(line, area);
    }
}

/// How many lines to leave out at the top, so that the selected row is whole on the
/// screen, with the title of its group if that is right above and there is room for both.
fn scroll(old: usize, selected: Option<&Selected>, count: usize, height: usize) -> usize {
    let mut offset = old.min(count.saturating_sub(height));
    if let Some(selected) = selected {
        let lines = &selected.lines;
        offset = offset.max(lines.end.saturating_sub(height));
        let title = selected.title.filter(|title| lines.end - title <= height);
        offset = offset.min(title.unwrap_or(lines.start));
    }
    offset
}

impl Look {
    /// For rows this wide.
    fn of(app: &App, width: usize) -> Self {
        if matches!(app.layout, config::Layout::Detail) {
            return Self::List;
        }
        let shows_issues = app.view.shows_issues();
        // More about each Issue, since most have no Worktree to say anything about.
        let mut fixed = Vec::new();
        if shows_issues {
            fixed.push((Column::Priority, PRIORITY_WIDTH));
            if width >= WIDTH_WITH_LABELS {
                fixed.push((Column::Labels, LABELS_WIDTH));
            }
        }
        let ends = [(Column::Pr, PR_WIDTH), (Column::Tabs, TABS_WIDTH)];
        let taken = fixed.iter().chain(&ends).map(|(_, width)| width + GAP);
        let room = width.saturating_sub(MARGIN + GAP + taken.sum::<usize>());
        // What the view lists comes first, and a title needs more room than a branch.
        let worktree = room * if shows_issues { 40 } else { 42 } / 100;
        let worktree = (Column::Worktree, worktree);
        let issue = (Column::Issue, room - worktree.1);
        let mut columns = if shows_issues {
            vec![issue]
        } else {
            vec![worktree, issue]
        };
        columns.extend(fixed);
        if shows_issues {
            columns.push(worktree);
        }
        columns.extend(ends);
        Self::Table(columns)
    }

    /// The names of the columns.
    fn names(&self, view: &View) -> Line<'static> {
        match self {
            Self::List if *view == View::Worktrees => " worktree".into(),
            Self::List => " issue".into(),
            Self::Table(columns) => {
                let names = columns.iter();
                let names = names.map(|(column, width)| (column.name().into(), *width));
                in_columns(false, names)
            }
        }
    }

    fn row(&self, app: &App, shown: &Shown, now: Time, is_selected: bool) -> Vec<Line<'static>> {
        let lines = match self {
            Self::List => {
                let mut line = summary_line(app, shown, now);
                line.spans.insert(0, selection_mark(is_selected));
                vec![line]
            }
            Self::Table(columns) => {
                let (mut top, mut below) = (Vec::new(), Vec::new());
                for (column, width) in columns {
                    let [first, second] = column.cells(*width, app, shown, now);
                    top.push((first, *width));
                    below.push((second, *width));
                }
                let line = |cells: Vec<_>| in_columns(is_selected, cells.into_iter());
                vec![line(top), line(below)]
            }
        };
        let style = if is_selected {
            Style::new().bg(SELECTED)
        } else {
            Style::new()
        };
        lines.into_iter().map(|line| line.style(style)).collect()
    }
}

/// What every line of the selected row starts with, or the room for it.
fn selection_mark(is_selected: bool) -> Span<'static> {
    if is_selected {
        "▌".cyan()
    } else {
        " ".into()
    }
}

/// A line of the table layout: each cell as wide as its column, after the mark of the
/// selection.
fn in_columns(
    is_selected: bool,
    cells: impl Iterator<Item = (Line<'static>, usize)>,
) -> Line<'static> {
    let mut spans = vec![selection_mark(is_selected), " ".repeat(MARGIN - 1).into()];
    for (at, (cell, width)) in cells.enumerate() {
        if at > 0 {
            spans.push(" ".repeat(GAP).into());
        }
        spans.extend(fit(cell, width));
    }
    spans.into()
}

/// Makes a line exactly this wide: filled up, or cut off with a sign that there is more.
fn fit(line: Line<'static>, width: usize) -> Vec<Span<'static>> {
    let wide = line.width();
    let mut spans = line.spans;
    if wide <= width {
        spans.push(" ".repeat(width - wide).into());
        return spans;
    }
    // One is for the sign.
    let mut room = width.saturating_sub(1);
    let mut kept = Vec::new();
    let mut is_full = false;
    for span in spans {
        let mut text = String::new();
        for character in span.content.chars() {
            text.push(character);
            // Of the text so far, because some characters change how wide the one before
            // them is.
            if Span::raw(text.as_str()).width() > room {
                text.pop();
                is_full = true;
                break;
            }
        }
        room -= Span::raw(text.as_str()).width();
        kept.push(Span::styled(text, span.style));
        if is_full {
            break;
        }
    }
    if width > 0 {
        kept.push("…".dark_gray());
    }
    kept.push(" ".repeat(room).into());
    kept
}

impl Column {
    fn name(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Issue => "issue",
            Self::Priority => "priority",
            Self::Labels => "labels",
            Self::Pr => "PR",
            Self::Tabs => "tabs",
        }
    }

    /// What it says about a row, and below that what belongs to it. What says nothing is
    /// left out. The width is for what has to stay when the rest is cut off.
    fn cells(self, width: usize, app: &App, shown: &Shown, now: Time) -> [Line<'static>; 2] {
        let project = shown.project();
        let worktree = shown.worktree();
        match self {
            Self::Worktree => {
                // The rows of the other views are about their Issues.
                let style = if app.view.shows_issues() {
                    Style::new()
                } else {
                    Style::new().bold()
                };
                // Also "clean", because an empty line would look like a gap.
                let git = worktree.map(|worktree| git_line(&worktree.git, project.old));
                [
                    worktree_line(app, shown, style, width),
                    git.unwrap_or_default(),
                ]
            }
            Self::Issue => issue_cells(app, shown, now),
            Self::Priority => {
                let Some(details) = shown.item.details() else {
                    return Default::default();
                };
                let extra = &details.extra;
                let updated = extra.updated_at.map(|at| ago(now.saturating_sub(at)));
                [
                    extra.priority.map(priority).unwrap_or_default().into(),
                    updated.unwrap_or_default().dark_gray().into(),
                ]
            }
            Self::Labels => {
                let Some(details) = shown.item.details() else {
                    return Default::default();
                };
                let extra = &details.extra;
                // Mine are all mine.
                let assignees: &[String] = if app.shows_every_issue {
                    &extra.assignees
                } else {
                    &[]
                };
                [
                    first_of(&extra.labels, Style::new(), width),
                    first_of(assignees, Style::new().dark_gray(), width),
                ]
            }
            Self::Pr => {
                let Some(worktree) = worktree else {
                    return Default::default();
                };
                let checks = checks_line(worktree.pr.as_ref());
                let mut below = checks.map(|line| line.spans).unwrap_or_default();
                // Below, where it always fits: the number and the state can fill the
                // column.
                if worktree.pr.is_some() && project.has_missed_pr(worktree) {
                    below.push(failure_mark(worktree.pr_fetched, now));
                }
                [pr_line(worktree), spaced(below)]
            }
            Self::Tabs => {
                let tabs = worktree.and_then(|worktree| tabs_line(&worktree.tabs, &app.tabs));
                [tabs.unwrap_or_default(), row_age(app, shown, now)]
            }
        }
    }
}

/// The branch of a row, or how to get a Worktree for an Issue without one.
fn worktree_line(app: &App, shown: &Shown, style: Style, width: usize) -> Line<'static> {
    let [_, in_branch, ..] = &shown.matches;
    let Some(first) = shown.worktree() else {
        return start_hint(app).into();
    };
    let branch = highlight(&first.branch, in_branch, style);
    let more = shown.item.more_worktrees().len();
    with_more(branch, more, Style::new().yellow(), width)
}

/// Something with how many more of it there are, which stays when the text is too long
/// for the width.
fn with_more(
    mut spans: Vec<Span<'static>>,
    more: usize,
    style: Style,
    width: usize,
) -> Line<'static> {
    if more > 0 {
        let count = Span::styled(format!(" +{more}"), style);
        let room = width.saturating_sub(count.width());
        if Line::from(spans.clone()).width() > room {
            spans = fit(spans.into(), room);
        }
        spans.push(count);
    }
    spans.into()
}

/// The first of some names, with how many more there are.
fn first_of(names: &[String], style: Style, width: usize) -> Line<'static> {
    let Some((first, more)) = names.split_first() else {
        return Line::default();
    };
    let first = vec![Span::styled(first.clone(), style)];
    with_more(first, more.len(), Style::new().dark_gray(), width)
}

/// How much an Issue matters, with a sign that tells it without its colour.
fn priority(priority: Priority) -> Span<'static> {
    match priority {
        Priority::Urgent => "‼ urgent".red(),
        Priority::High => "↑ high".yellow(),
        Priority::Medium => "= medium".into(),
        Priority::Low => "↓ low".dark_gray(),
    }
}

/// The title of the Issue of a row, and below it the key with what else there is to say.
fn issue_cells(app: &App, shown: &Shown, now: Time) -> [Line<'static>; 2] {
    let [_, _, in_key, in_title] = &shown.matches;
    let by_state = app.grouping() == Grouping::State;
    let mut about = Vec::new();
    let title = match &shown.item {
        Item::Issue { key, details, .. } => {
            about.push(highlight(key, in_key, Style::new().dark_gray()).into());
            // The title of the group says it already.
            if !by_state {
                about.push(state(details).into());
            }
            highlight(&details.title, in_title, Style::new().bold()).into()
        }
        Item::Worktree(worktree) => match &worktree.issue {
            None => "no issue".dark_gray().into(),
            Some(issue) => match &issue.details {
                // Nothing else to put first.
                None => linked_key(shown, issue, Style::new(), now),
                Some(details) => {
                    about.push(linked_key(shown, issue, Style::new().dark_gray(), now));
                    // The title of the group says it already, unless the Tracker has its
                    // own name for the State category.
                    if !(by_state && details.is_state_named_like_category()) {
                        about.push(state(details).into());
                    }
                    highlight(&details.title, in_title, Style::new()).into()
                }
            },
        },
    };
    if by_state {
        about.push(projects_line(shown));
    }
    let mut below = Line::default();
    for part in about {
        if !below.spans.is_empty() {
            below.push_span(" · ".dark_gray());
        }
        below.spans.extend(part.spans);
    }
    [title, below]
}

/// The state of an Issue in its Tracker, in the colour of its kind.
fn state(details: &Details) -> Span<'static> {
    details.state.clone().fg(kind_color(details.kind))
}

/// The key of the Issue of a Worktree, with what there is to say about the link.
fn linked_key(shown: &Shown, issue: &Issue, style: Style, now: Time) -> Line<'static> {
    let [_, _, in_key, _] = &shown.matches;
    let mut parts = Vec::new();
    let mut key = Vec::new();
    let mut style = style;
    if issue.guess {
        key.push("~".dark_gray());
        style = style.not_bold().italic();
    }
    key.extend(highlight(&issue.key, in_key, style));
    if shown.project().has_missed_issue(issue) {
        parts.push(failure_mark(issue.fetched, now));
    }
    if issue.shared {
        parts.push("shared".yellow());
    }
    if issue.details.is_none() && issue.error.is_some() {
        parts.push("not found".yellow());
    }
    let mut line = Line::from(key);
    for part in parts {
        line.push_span(" ");
        line.push_span(part);
    }
    line
}

/// The PR of a Worktree, or why there is none to show.
fn pr_line(worktree: &Worktree) -> Line<'static> {
    let Some(pr) = &worktree.pr else {
        return match worktree.pr_lookup {
            PrLookup::Failed { .. } => "⚠ unknown".red().into(),
            PrLookup::Never => "not fetched".dark_gray().into(),
            PrLookup::Done | PrLookup::NoForge => Line::default(),
        };
    };
    spaced(vec![format!("#{}", pr.number).into(), pr_state(pr)])
}

/// How old the oldest is that was fetched for the row, only if that is too old to trust.
fn row_age(app: &App, shown: &Shown, now: Time) -> Line<'static> {
    let project = shown.project();
    if app.is_fetching_for(shown) {
        return spinner(now).to_string().cyan().into();
    }
    let worktree = match &shown.item {
        Item::Worktree(worktree) => worktree,
        Item::Issue { fetched, .. } => return age_if_old(*fetched, now),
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
    age_if_old(oldest, now)
}

/// The age of something fetched, unless it is new enough.
fn age_if_old(fetched: Option<Time>, now: Time) -> Line<'static> {
    match fetched {
        Some(at) if now.saturating_sub(at) < OLD => Line::default(),
        _ => age_line(fetched, now),
    }
}

/// A row of the list next to the pane: what it is, and what needs attention.
fn summary_line(app: &App, shown: &Shown, now: Time) -> Line<'static> {
    let [_, in_branch, in_key, in_title] = &shown.matches;
    let by_state = app.grouping() == Grouping::State;
    let mut spans = match &shown.item {
        Item::Worktree(worktree) => highlight(&worktree.branch, in_branch, Style::new()),
        Item::Issue { key, details, .. } => {
            let mut spans = highlight(key, in_key, Style::new().bold());
            // The title of the group says it already.
            if !by_state {
                spans.extend([" ".into(), state(details)]);
            }
            spans.push(" ".into());
            spans.extend(highlight(&details.title, in_title, Style::new()));
            spans
        }
    };
    if by_state {
        spans.insert(0, " ".into());
        spans.splice(0..0, projects_line(shown).spans);
    }
    let marks = marks(app, shown, now);
    // Before the title of an Issue, which can be cut off.
    let at = match &shown.item {
        Item::Worktree(_) => spans.len(),
        Item::Issue { .. } => 0,
    };
    spans.splice(at..at, marks);
    spans.into()
}

/// The Project of a row, or how many it could be for: their names don't fit.
fn projects_line(shown: &Shown) -> Line<'static> {
    let style = Style::new().dark_gray();
    match &shown.projects[..] {
        [project] => highlight(&project.name, &shown.matches[0], style).into(),
        projects => Span::styled(format!("{} Projects", projects.len()), style).into(),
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

//! The pane about the selected row in the detail layout.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Padding, Paragraph, Wrap};

use crate::cache::LastRefresh;
use crate::clock::Time;
use crate::dashboard::app::App;
use crate::dashboard::draw::{
    age_line, block, checks_line, checks_sign, current_checks, failure_mark, git_line, kind_color,
    one_line, pr_state, shorten, spinner, start_hint, tabs_line,
};
use crate::dashboard::shown::{Item, Shown, names, worktrees_of};
use crate::forge::{Counts, Mergeability, PrState, PullRequest, Reviews};
use crate::list::{Row, Worktree};

const BAND: Color = Color::Rgb(30, 33, 46);
/// How far its text is from each side.
const BAND_PADDING: u16 = 2;

pub fn draw(frame: &mut Frame, area: Rect, app: &App, now: Time) {
    let Some(shown) = app.selected() else {
        frame.render_widget(block(), area);
        return;
    };
    let head = head(app, &shown, area.width.saturating_sub(2 * BAND_PADDING));
    let height = u16::try_from(head.len()).expect("it has few lines");
    let [band, top, bottom] = Layout::vertical([
        Constraint::Length(height),
        Constraint::Fill(1),
        Constraint::Fill(1),
    ])
    .areas(area);
    let style = Block::new()
        .style(Style::new().bg(BAND))
        .padding(Padding::horizontal(BAND_PADDING));
    frame.render_widget(Paragraph::new(head).block(style), band);

    let halves = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]);
    let [git, pr] = halves.areas(top);
    let [issue, tabs] = halves.areas(bottom);
    for (area, title, lines) in [
        (git, "Git", git_lines(app, &shown)),
        (pr, "Pull request", pr_lines(&shown, now)),
        (issue, "Issue", issue_lines(&shown, now)),
        (tabs, "Tab & sync", sync_lines(app, &shown, now)),
    ] {
        let block = block()
            .title(format!(" {title} ").cyan().bold())
            .padding(Padding::horizontal(1));
        let section = Paragraph::new(lines).wrap(Wrap { trim: false });
        frame.render_widget(section.block(block), area);
    }
}

/// What the row is, its badges, and what disagrees, in lines of at most this width.
fn head(app: &App, shown: &Shown, width: u16) -> Vec<Line<'static>> {
    let worktree = shown.worktree();
    let title = match (&shown.item, worktree) {
        (Item::Issue { issue, details, .. }, None) => vec![
            format!("{} ", issue.key).cyan().bold(),
            details.title.clone().bold(),
        ],
        (_, worktree) => {
            let branch = worktree.map_or("", |worktree| &worktree.branch);
            vec!["⎇ ".cyan().bold(), branch.to_owned().bold()]
        }
    };
    let place = match &shown.projects[..] {
        [project] => {
            let path = worktree.map_or(&project.path, |worktree| &worktree.path);
            format!("{} · {}", project.name, shorten(path, app))
        }
        projects => format!("for any of {}", names(projects)),
    };

    let mut badges = Vec::new();
    if let Some(details) = shown.item.details() {
        badges.push(badge(details.state.clone(), kind_color(details.kind)));
    }
    if let Some(pr) = worktree.and_then(|worktree| worktree.pr.as_ref()) {
        let state = pr_state(pr);
        let color = state.style.fg.unwrap_or(Color::Gray);
        badges.push(badge(format!("PR #{} {}", pr.number, state.content), color));
    }
    if let Some(checks) = current_checks(worktree.and_then(|worktree| worktree.pr.as_ref())) {
        let sign = checks_sign(checks.state);
        let color = sign.style.fg.unwrap_or(Color::Gray);
        badges.push(badge(format!("checks {}", sign.content), color));
    }
    let badges = badges.into_iter().flat_map(|badge| [badge, " ".into()]);

    let mut lines = vec![
        Line::from(title),
        Line::from(place).dark_gray(),
        badges.collect(),
    ];
    let own = worktree.and_then(Worktree::mismatch);
    let own = own.map(|mismatch| format!("⚠ {mismatch}"));
    // The rest of the pane is about the first one.
    let more = shown.item.more_worktrees().iter();
    let more = more.filter_map(|(project, worktree)| {
        let name = shown.name_of(project, worktree);
        Some(format!("⚠ {name}: {}", worktree.mismatch()?))
    });
    for warning in own.into_iter().chain(more) {
        let warning = wrap(&warning, usize::from(width)).into_iter();
        lines.extend(warning.map(|line| Line::from(line).yellow()));
    }
    lines
}

fn badge(text: String, color: Color) -> Span<'static> {
    format!(" {text} ").black().bg(color).bold()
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

/// A line with a name in front.
fn field(name: &str, value: impl Into<Line<'static>>) -> Line<'static> {
    let mut line = value.into();
    line.spans.insert(0, format!("{name:<9}").dark_gray());
    line
}

fn git_lines(app: &App, shown: &Shown) -> Vec<Line<'static>> {
    let Some(worktree) = shown.worktree() else {
        return vec![
            Line::from("No Worktree yet").dark_gray(),
            start_hint(app).into(),
        ];
    };
    let git = &worktree.git;
    let mut lines = Vec::new();
    match &git.divergence {
        None => lines.push(field("commits", "?".dark_gray())),
        Some(compared) => {
            for (name, sign, count) in [
                ("ahead", '↑', compared.ahead),
                ("behind", '↓', compared.behind),
            ] {
                let value = match count {
                    0 => "–".dark_gray(),
                    1 => format!("{sign}1 commit").into(),
                    _ => format!("{sign}{count} commits").into(),
                };
                lines.push(field(name, value));
            }
        }
    }
    let mut uncommitted = git.clone();
    // They have their own lines.
    uncommitted.divergence = None;
    uncommitted.has_conflicts = false;
    lines.push(field("changes", git_line(&uncommitted, false)));
    if git.has_conflicts {
        let text = "✗ now, or when it is merged";
        lines.push(field("conflicts", Line::from(text).red()));
    }
    lines
}

fn pr_lines(shown: &Shown, now: Time) -> Vec<Line<'static>> {
    let Some(worktree) = shown.worktree() else {
        return vec!["–".dark_gray().into()];
    };
    let Some(pr) = &worktree.pr else {
        let reason = one_line(&shown.project().why_no_pr(worktree));
        let line = Line::from(reason);
        return vec![if shown.project().has_missed_pr(worktree) {
            line.red()
        } else {
            line.dark_gray()
        }];
    };
    let title = vec![format!("#{} ", pr.number).bold(), pr.title.clone().into()];
    let mut lines = vec![Line::from(title)];
    if shown.project().has_missed_pr(worktree) {
        let mut line = Line::from(failure_mark(worktree.pr_fetched, now));
        line.push_span(format!(" {}", one_line(&shown.project().why_no_pr(worktree))).red());
        lines.push(line);
    }
    let into = format!(" into {}", pr.base).dark_gray();
    lines.push(field("state", vec![state_word(pr), into]));
    // The rest doesn't matter any more once the PR is over.
    if pr.state == PrState::Open {
        lines.push(field(
            "reviews",
            match pr.reviews {
                None => "none needed".dark_gray(),
                Some(Reviews::Approved) => "✓ approved".green(),
                Some(Reviews::ChangesRequested) => "✗ changes requested".red(),
                Some(Reviews::ReviewRequired) => "waiting for one".yellow(),
            },
        ));
        let mut checks = checks_line(Some(pr));
        if let Some(found) = &pr.checks {
            checks.push_span(format!("  {}", describe_counts(&found.counts)).dark_gray());
        }
        lines.push(field("checks", checks));
        lines.push(field(
            "merging",
            match pr.mergeability {
                Mergeability::Mergeable => "no conflicts".dark_gray(),
                Mergeability::Conflict => "✗ conflict".red().bold(),
                Mergeability::Unknown => "not known yet".yellow(),
            },
        ));
    }
    lines
}

fn state_word(pr: &PullRequest) -> Span<'static> {
    match pr.state {
        PrState::Open if pr.draft => "draft".dark_gray(),
        PrState::Open => "open".blue(),
        PrState::Merged => "merged".magenta(),
        PrState::Closed => "closed without merging".dark_gray(),
    }
}

fn describe_counts(counts: &Counts) -> String {
    let counts = [
        (counts.failed, "failed"),
        (counts.pending, "running"),
        (counts.cancelled, "cancelled"),
        (counts.passed, "passed"),
        (counts.skipped, "skipped"),
    ];
    let counts = counts.into_iter().filter(|(count, _)| *count > 0);
    let counts: Vec<String> = counts
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
    counts.join(", ")
}

fn issue_lines(shown: &Shown, now: Time) -> Vec<Line<'static>> {
    let link = shown
        .worktree()
        .and_then(|worktree| worktree.issue.as_ref());
    let Some(key) = shown.item.key() else {
        return vec![Line::from("No Issue for this Worktree").dark_gray()];
    };
    let details = shown.item.details();
    let mut title = vec![format!("{key} ").bold()];
    title.extend(details.map(|details| details.title.clone().into()));
    let mut lines = vec![Line::from(title)];
    if let Some(details) = details {
        let mut state = vec![details.state.clone().fg(kind_color(details.kind))];
        if !details.is_state_named_like_category() {
            state.push(format!(" ({})", details.category).dark_gray());
        }
        lines.push(field("state", state));
    }
    let Some(link) = link else {
        return lines;
    };
    let kind = if link.guess {
        "~ guessed from the branch's name".italic()
    } else {
        "stored".dark_gray()
    };
    lines.push(field("link", kind));
    let this = shown.worktree().map(|worktree| &worktree.path);
    let all = match &shown.item {
        Item::Issue { worktrees, .. } => worktrees.clone(),
        Item::Worktree(_) => worktrees_of([shown.project()], |issue| issue.key == key),
    };
    let others = all.into_iter();
    let others: Vec<String> = others
        .filter(|(_, worktree)| Some(&worktree.path) != this)
        .map(|(project, worktree)| shown.name_of(project, worktree))
        .collect();
    if !others.is_empty() {
        lines.push(field(
            "shared",
            format!("with {}", others.join(", ")).yellow(),
        ));
    }
    if shown.project().has_missed_issue(link) {
        lines.push(field("fetched", failure_mark(link.fetched, now)));
    } else if details.is_none() {
        let reason = link.error.as_ref().map(|error| one_line(&error.message));
        let reason = reason.unwrap_or_else(|| "not fetched yet".to_owned());
        lines.push(Line::from(reason).yellow());
    }
    lines
}

fn sync_lines(app: &App, shown: &Shown, now: Time) -> Vec<Line<'static>> {
    let project = shown.project();
    // What isn't for one Project yet has nothing to do with a Forge.
    let forge = project.forge.as_ref().filter(|_| shown.projects.len() == 1);
    let mut lines = Vec::new();
    if let Some(worktree) = shown.worktree() {
        lines.push(field("tabs", tabs_line(&worktree.tabs, &app.tabs)));
        let listed = if project.old {
            "old, because wt fails".yellow()
        } else {
            "live".dark_gray()
        };
        lines.push(field("git", listed));
    }
    for (name, last) in [("issues", shown.issue_refresh()), ("PRs", forge)] {
        lines.extend(last.map(|last| field(name, fetched(app, project, last, now))));
    }
    lines
}

/// How old something fetched for the Project is, and why it isn't newer.
fn fetched(app: &App, project: &Row, last: &LastRefresh, now: Time) -> Line<'static> {
    if app.is_fetching(project) {
        return Line::from(format!("{} fetching", spinner(now))).cyan();
    }
    let mut line = age_line(last.at, now);
    if last.at.is_some() {
        line.push_span(" ago".dark_gray());
    }
    if let Some(error) = &last.error {
        line.push_span(format!(" {}", one_line(&error.message)).red());
    }
    line
}

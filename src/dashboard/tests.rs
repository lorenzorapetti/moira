//! What the user sees and what the keys do, with a fixed size and clock.

use std::collections::HashMap;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier};

use crate::cache::LastRefresh;
use crate::clock::Time;
use crate::config::{Config, Layout, StateKind};
use crate::dashboard::actions::{
    InProject, NameQuery, NamesFound, Opening, Order, Outcome, Said, SessionChoice, ToStart,
    WorktreeAt,
};
use crate::dashboard::app::{App, Effect, Grouping, OpenTabs, Snapshot, Title, View};
use crate::dashboard::draw;
use crate::dashboard::fixtures::{self, issue, last, project, worktree};
use crate::dashboard::shown::{self, Item, Shown};
use crate::error::{Error, Kind};
use crate::forge::{Counts, Mergeability, PrState, PullRequest, Reviews};
use crate::issue_branch::Suggested;
use crate::list::{ListedIssue, PrLookup, Row, Worktree};
use crate::open::{ChosenSession, Destination};
use crate::tracker::{Extra, Position, Priority};
use crate::wt::{Hook, Hooks, Unmanaged};

const SECOND: Time = 1000;
const MINUTE: Time = 60 * SECOND;
const HOUR: Time = 60 * MINUTE;
const DAY: Time = 24 * HOUR;
/// The clock of every screen.
const NOW: Time = 100_000 * MINUTE;

fn app() -> App {
    app_with("")
}

fn app_with(config: &str) -> App {
    let config = Config::parse(config).unwrap();
    App::new(&config, Layout::Table, Some("/code".to_owned()))
}

/// Two Projects with a bit of everything.
fn busy() -> App {
    make_busy(app())
}

fn make_busy(mut app: App) -> App {
    app.show(Snapshot {
        projects: vec![api(), shop()],
        ..Snapshot::default()
    });
    app.tabs = OpenTabs::Known(HashMap::from([
        ("window:1".to_owned(), true),
        ("window:2".to_owned(), true),
        ("window:gone".to_owned(), false),
    ]));
    app
}

fn api() -> Row {
    let limits = Worktree {
        git: fixtures::git(2, 0, None),
        issue: Some(issue("OPS-7", "Rate limits", "Doing", StateKind::Started)),
        pr: Some(PullRequest {
            number: 8,
            reviews: Some(Reviews::Approved),
            ..fixtures::pr()
        }),
        tabs: vec!["window:gone".to_owned()],
        ..worktree("api", "ops-7-limits")
    };
    let mut row = project("api", vec![limits, worktree("api", "spike")]);
    row.tracker = Some(last(NOW - 3 * MINUTE));
    row.every_issue_refresh = Some(LastRefresh::default());
    row.forge = Some(last(NOW - 30 * SECOND));
    let mut keys = listed("OPS-9", "Rotate the keys", "Todo", StateKind::Open);
    // Too long for its column.
    let labels = ["infrastructure", "security", "keys"];
    keys.details.extra = extra(Some(Priority::Medium), 40 * DAY, &labels, &["Ada Lovelace"]);
    row.issues = vec![
        keys,
        // The Tracker says nothing else about it.
        listed("OPS-7", "Rate limits", "Doing", StateKind::Started),
    ];
    row
}

fn listed(key: &str, title: &str, state: &str, kind: StateKind) -> ListedIssue {
    fixtures::listed(key, title, state, kind, NOW - 3 * MINUTE)
}

/// What else a Tracker says about an Issue that changed this long ago.
fn extra(priority: Option<Priority>, age: Time, labels: &[&str], assignees: &[&str]) -> Extra {
    let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    Extra {
        priority,
        updated_at: Some(NOW - age),
        labels: owned(labels),
        assignees: owned(assignees),
    }
}

fn shop() -> Row {
    let mut guessed = issue("ENG-12", "Fix the login", "Started", StateKind::Started);
    guessed.guess = true;
    let login = Worktree {
        git: fixtures::git(3, 1, Some((10, 2))),
        issue: Some(guessed),
        pr: Some(fixtures::pr_with_running_checks()),
        tabs: vec!["window:1".to_owned(), "window:2".to_owned()],
        ..worktree("shop", "eng-12-login")
    };
    let mut conflicts = fixtures::git(1, 9, None);
    conflicts.has_conflicts = true;
    let counts = Counts {
        passed: 4,
        failed: 1,
        ..Counts::default()
    };
    let cart = Worktree {
        git: conflicts,
        issue: Some(issue("ENG-30", "Empty the cart", "Todo", StateKind::Open)),
        pr: Some(PullRequest {
            number: 52,
            mergeability: Mergeability::Conflict,
            checks: fixtures::checks(counts),
            ..fixtures::pr()
        }),
        ..worktree("shop", "eng-30-cart")
    };
    let old = Worktree {
        issue: Some(issue("ENG-4", "Old prices", "Done", StateKind::Done)),
        pr: Some(PullRequest {
            number: 40,
            state: PrState::Merged,
            ..fixtures::pr()
        }),
        ..worktree("shop", "eng-4-prices")
    };
    let mut row = project("shop", vec![login, cart, old]);
    row.tracker = Some(last(NOW - 12 * MINUTE));
    row.forge = Some(last(NOW - 30 * SECOND));
    row.unmanaged = vec![Unmanaged {
        path: "/code/shop.detached".to_owned(),
    }];
    let mut login = listed("ENG-12", "Fix the login", "Started", StateKind::Started);
    login.details.extra = extra(
        Some(Priority::Urgent),
        2 * HOUR,
        &["bug"],
        &["Ada Lovelace"],
    );
    let gift_cards = || {
        let mut issue = listed("ENG-41", "Gift cards", "Backlog", StateKind::Open);
        issue.details.extra = extra(
            Some(Priority::Low),
            3 * DAY,
            &["feature", "shop"],
            &["Ada Lovelace"],
        );
        issue
    };
    let mut cart = listed("ENG-30", "Empty the cart", "Todo", StateKind::Open);
    let assignees = ["Grace Hopper", "Linus Torvalds"];
    cart.details.extra = extra(Some(Priority::High), 20 * MINUTE, &[], &assignees);
    let mut refunds = listed("ENG-44", "Refunds", "Todo", StateKind::Open);
    // Nobody has it.
    refunds.details.extra = extra(None, 65 * DAY, &["bug", "payments", "shop"], &[]);
    row.issues = vec![login, gift_cards()];
    // Mine is in both lists.
    row.every_issue = vec![gift_cards(), cart, refunds];
    row.every_issue_refresh = Some(last(NOW - 4 * MINUTE));
    row
}

/// The dashboard of `busy` with the view of its account.
fn busy_issues() -> App {
    let mut app = busy();
    press(&mut app, KeyCode::Tab);
    app
}

/// The detail layout with this Worktree selected, which is the only one.
fn detail(project: Row) -> App {
    let mut app = app();
    app.show(Snapshot {
        projects: vec![project],
        ..Snapshot::default()
    });
    press(&mut app, KeyCode::Char('v'));
    app
}

fn draw_at(app: &mut App, width: u16, now: Time) -> TestBackend {
    draw_in(app, (width, 24), now)
}

fn draw_in(app: &mut App, size: (u16, u16), now: Time) -> TestBackend {
    let mut terminal = Terminal::new(TestBackend::new(size.0, size.1)).unwrap();
    terminal.draw(|frame| draw::draw(frame, app, now)).unwrap();
    terminal.backend().clone()
}

/// In a terminal high enough for the detail layout.
fn draw_detail(app: &mut App) -> TestBackend {
    draw_in(app, (130, 26), NOW)
}

fn draw(app: &mut App) -> TestBackend {
    draw_at(app, 130, NOW)
}

/// The first cell of this text on the screen.
fn cell_of(screen: &TestBackend, text: &str) -> Cell {
    let buffer = screen.buffer();
    let text: Vec<char> = text.chars().collect();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            let is_here = text.iter().enumerate().all(|(at, character)| {
                let x = x + u16::try_from(at).unwrap();
                let cell = buffer.cell((x, y));
                cell.is_some_and(|cell| cell.symbol() == character.to_string())
            });
            if is_here {
                return buffer[(x, y)].clone();
            }
        }
    }
    panic!("it isn't on the screen:\n{screen}");
}

fn press(app: &mut App, code: KeyCode) -> Option<Effect> {
    app.press(&KeyEvent::new(code, KeyModifiers::NONE), NOW)
}

fn type_text(app: &mut App, text: &str) {
    for character in text.chars() {
        press(app, KeyCode::Char(character));
    }
}

/// The branches in the order shown.
fn branches(app: &App) -> Vec<&str> {
    let groups = app.groups().into_iter();
    groups
        .flat_map(|group| group.rows)
        .map(|shown| shown.worktree().unwrap().branch.as_str())
        .collect()
}

/// The keys of the Issues in the order shown.
fn keys(app: &App) -> Vec<&str> {
    let rows = app.groups().into_iter().flat_map(|group| group.rows);
    rows.map(|shown| key(&shown)).collect()
}

fn key<'a>(shown: &Shown<'a>) -> &'a str {
    match &shown.item {
        Item::Issue { key, .. } => key,
        Item::Worktree(worktree) => panic!("{} is no Issue", worktree.branch),
    }
}

fn selected(app: &App) -> &str {
    let worktree = app.selected().and_then(|shown| shown.worktree());
    worktree.map_or("", |worktree| &worktree.branch)
}

fn selected_key(app: &App) -> &str {
    app.selected().map_or("", |shown| key(&shown))
}

/// What the dashboard says after this key, which opens nothing.
fn message(app: &mut App, code: KeyCode) -> String {
    assert_eq!(press(app, code), None);
    said(app, NOW).unwrap_or_default().to_owned()
}

/// The first message at this time.
fn said(app: &App, now: Time) -> Option<&str> {
    let first = app.messages(now).first()?;
    Some(&first.text)
}

#[test]
fn every_worktree_by_project() {
    insta::assert_snapshot!(draw(&mut busy()));
}

#[test]
fn every_worktree_by_category() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('g'));
    insta::assert_snapshot!(draw(&mut app));
}

#[test]
fn a_narrow_terminal() {
    insta::assert_snapshot!(draw_at(&mut busy(), 90, NOW));
}

#[test]
fn a_search() {
    let mut app = busy();
    type_text(&mut app, "/login");
    let screen = draw(&mut app);
    insta::assert_snapshot!(screen);
    // In the title of the Issue.
    let title = line_of(&screen, "Fix the login");
    let line = screen.to_string();
    let line = line.lines().nth(usize::from(title)).unwrap();
    let (before, _) = line.split_once("Fix the login").unwrap();
    // After the quote of the line.
    let start = u16::try_from(before.chars().count()).unwrap() - 1;
    let is_found = |at: u16| {
        let cell = &screen.buffer()[(start + at, title)];
        cell.modifier.contains(Modifier::UNDERLINED)
    };
    assert_eq!(
        (0..13).map(is_found).collect::<Vec<_>>(),
        [vec![false; 8], vec![true; 5]].concat()
    );
}

#[test]
fn a_search_marks_the_name_of_a_project() {
    let mut app = busy();
    type_text(&mut app, "/shop");
    let found = |app: &mut App, text| cell_of(&draw(app), text).modifier;
    assert!(found(&mut app, "shop  ~").contains(Modifier::UNDERLINED));
    type_text(&mut app, " login");
    assert!(found(&mut app, "shop  ~").contains(Modifier::UNDERLINED));
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Esc);
    assert!(!found(&mut app, "shop  ~").contains(Modifier::UNDERLINED));
}

#[test]
fn a_tab_that_rex_was_not_asked_about_is_not_closed() {
    let mut row = shop();
    row.worktrees.truncate(1);
    let mut app = app();
    app.show(Snapshot {
        projects: vec![row],
        ..Snapshot::default()
    });
    for (known, tabs) in [
        (vec![], "…"),
        (vec![("window:1", false)], "…"),
        (vec![("window:1", true)], "▣ 1"),
        // Nothing says so.
        (vec![("window:1", false), ("window:2", false)], ""),
    ] {
        let known = known.into_iter();
        app.tabs = OpenTabs::Known(known.map(|(id, open)| (id.to_owned(), open)).collect());
        let screen = draw(&mut app).to_string();
        let row = screen.lines().find(|line| line.contains("eng-12-login"));
        let (_, after) = row.unwrap().split_once("#51 open").unwrap();
        let after = after.trim_end_matches(['"', '│']);
        assert_eq!(after.trim(), tabs, "{screen}");
    }
}

#[test]
fn why_the_tabs_are_unknown_is_never_left_out() {
    let mut app = busy();
    app.snapshot.problems = (1..=5).map(|number| format!("problem {number}")).collect();
    app.tabs = OpenTabs::Unknown("Rex isn't running".to_owned());
    let screen = draw(&mut app).to_string();
    assert!(
        screen.contains("Tabs unknown: Rex isn't running"),
        "{screen}"
    );
    assert!(screen.contains("and 3 more"), "{screen}");
}

#[test]
fn a_missing_daemon() {
    let mut app = busy();
    app.lacks_daemon = true;
    insta::assert_snapshot!(draw(&mut app));
}

#[test]
fn that_the_daemon_is_missing_is_never_left_out() {
    let mut app = busy();
    app.snapshot.problems = (1..=5).map(|number| format!("problem {number}")).collect();
    app.lacks_daemon = true;
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("and 2 more"), "{screen}");
    assert!(screen.contains("daemon not running"), "{screen}");
}

#[test]
fn nothing_to_show() {
    insta::assert_snapshot!(draw(&mut app()));
}

#[test]
fn what_fails_blanks_only_its_own_columns() {
    let mut app = busy();
    let error = Error::new(Kind::Auth, "Linear rejected the token");
    let mut shop = shop();
    // The Issues of the last time stay, but nothing was ever fetched about one.
    shop.tracker = Some(fixtures::failed(Some(NOW - 60 * MINUTE), error.clone()));
    shop.worktrees[1].issue.as_mut().unwrap().details = None;
    for at in [0, 2] {
        let issue = shop.worktrees[at].issue.as_mut().unwrap();
        issue.fetched = Some(NOW - 60 * MINUTE);
    }
    let mut api = api();
    api.old = true;
    api.error = Some(Error::new(Kind::WtFailed, "wt list took too long"));
    let mut gone = project("gone", Vec::new());
    gone.missing = true;
    let mut source = fixtures::source(false);
    source.error = Some(error);
    app.show(Snapshot {
        projects: vec![api, gone, shop],
        sources: vec![source],
        ..Snapshot::default()
    });
    app.tabs = OpenTabs::Unknown("Rex isn't running".to_owned());
    insta::assert_snapshot!(draw(&mut app));
}

#[test]
fn a_forge_that_fails_says_so_for_the_prs() {
    let mut shop = shop();
    let failure = || PrLookup::Failed {
        error: Error::new(Kind::Unavailable, "GitHub can't be reached"),
    };
    shop.worktrees[0].pr_lookup = failure();
    shop.worktrees[0].pr_fetched = Some(NOW - 3 * 60 * MINUTE);
    shop.worktrees[1].pr = None;
    shop.worktrees[1].pr_lookup = failure();
    let mut app = app();
    app.show(Snapshot {
        projects: vec![shop],
        ..Snapshot::default()
    });
    let screen = draw(&mut app).to_string();
    // With how old that is.
    assert!(screen.contains("#51 open"), "{screen}");
    // Below it, with how old that is.
    assert!(screen.contains("◌ 5/7 ⚠ 3h"), "{screen}");
    assert!(screen.contains("⚠ unknown"), "{screen}");
    assert!(screen.contains("Empty the cart"), "{screen}");
}

#[test]
fn a_pr_that_could_not_be_looked_up_says_so_however_long_it_is() {
    let mut shop = shop();
    shop.worktrees[0].pr.as_mut().unwrap().number = 15200;
    shop.worktrees[0].pr_lookup = PrLookup::Failed {
        error: Error::new(Kind::Unavailable, "GitHub can't be reached"),
    };
    shop.worktrees[0].pr_fetched = Some(NOW - 3 * 60 * MINUTE);
    let mut app = app();
    app.show(Snapshot {
        projects: vec![shop],
        ..Snapshot::default()
    });
    let screen = draw_at(&mut app, 90, NOW).to_string();
    assert!(screen.contains("#15200 open"), "{screen}");
    assert!(screen.contains("⚠ 3h"), "{screen}");
}

#[test]
fn a_cell_that_is_cut_off_leaves_the_next_column_in_its_place() {
    let mut shop = shop();
    let details = shop.worktrees[0].issue.as_mut().unwrap().details.as_mut();
    // The heart is two characters, and as wide as two letters.
    details.unwrap().title =
        "Fix \u{2764}\u{fe0f} the login of everybody who can't get in".to_owned();
    let mut app = app();
    app.show(Snapshot {
        projects: vec![shop],
        ..Snapshot::default()
    });
    let screen = draw_at(&mut app, 90, NOW);
    let text = screen.to_string();
    // Each line is in quotes.
    let names = text.lines().nth(4).unwrap().trim_start_matches('"');
    let pr = names
        .chars()
        .take_while(|character| *character != 'P')
        .count();
    let row = line_of(&screen, "eng-12-login");
    let pr = u16::try_from(pr).unwrap();
    assert_eq!(screen.buffer()[(pr, row)].symbol(), "#", "{screen}");
}

#[test]
fn only_the_issues_a_tracker_could_not_read_are_marked() {
    let mut shop = shop();
    let answered = NOW - 5 * SECOND;
    let error = Error::new(Kind::Unavailable, "ENG-12: Linear can't be reached");
    shop.tracker = Some(LastRefresh {
        error: Some(error),
        ..last(answered)
    });
    let ages = [NOW - 3 * 60 * MINUTE, answered, answered];
    for (worktree, fetched) in shop.worktrees.iter_mut().zip(ages) {
        worktree.issue.as_mut().unwrap().fetched = Some(fetched);
    }
    let mut app = app();
    app.show(Snapshot {
        projects: vec![shop],
        ..Snapshot::default()
    });
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("~ENG-12 ⚠ 3h"), "{screen}");
    assert_eq!(screen.matches('⚠').count(), 1, "{screen}");
}

#[test]
fn rows_being_fetched_have_a_spinner() {
    let mut app = busy();
    // By its Tracker and its Forge.
    app.fetch_began("/code/shop".to_owned());
    app.fetch_began("/code/shop".to_owned());
    app.fetch_ended("/code/shop");
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("⠋ fetching 1"), "{screen}");
    // Its three rows and the header.
    assert_eq!(screen.matches('⠋').count(), 4, "{screen}");
    let later = draw_at(&mut app, 130, NOW + 100).to_string();
    assert_eq!(later.matches('⠙').count(), 4, "{later}");

    app.fetch_ended("/code/shop");
    let screen = draw(&mut app).to_string();
    assert!(!screen.contains('⠋'), "{screen}");
}

#[test]
fn an_age_gets_yellow_then_red() {
    for (age, all, row, color) in [
        (119 * SECOND, "up to date", "", Color::DarkGray),
        (2 * MINUTE, "fetched 2m ago", "", Color::Yellow),
        (10 * MINUTE - 1, "fetched 9m ago", "", Color::Yellow),
        (10 * MINUTE, "⚠ fetched 10m ago", "⚠ 10m", Color::Red),
        (3 * 60 * MINUTE, "⚠ fetched 3h ago", "⚠ 3h", Color::Red),
    ] {
        let mut app = app();
        app.show(Snapshot {
            projects: vec![fixtures::project_with_pr(fixtures::pr(), NOW - age)],
            ..Snapshot::default()
        });
        let screen = draw(&mut app);
        assert_eq!(cell_of(&screen, all).fg, color, "{all}");
        // The row only says it when that is too old to trust.
        let text = screen.to_string();
        let below = text.lines().find(|line| line.contains("✓ 7")).unwrap();
        let (_, after) = below.split_once("✓ 7").unwrap();
        assert_eq!(after.trim_end_matches(['"', '│']).trim(), row, "{screen}");
        if !row.is_empty() {
            assert_eq!(cell_of(&screen, &format!("{row} ")).fg, color, "{row}");
        }
    }
}

#[test]
fn a_source_that_never_answered_has_no_age() {
    let mut row = fixtures::project_with_pr(fixtures::pr(), NOW);
    row.forge = Some(LastRefresh::default());
    let mut app = app();
    app.show(Snapshot {
        projects: vec![row],
        ..Snapshot::default()
    });
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("not fetched yet"), "{screen}");
    assert!(screen.contains("never"), "{screen}");
}

#[test]
fn colors_carry_meaning() {
    let mut app = busy();
    let screen = draw(&mut app);
    for (text, color) in [
        ("✗conflict", Color::Red),
        ("✗ 1/5", Color::Red),
        ("◌ 5/7", Color::Yellow),
        ("approved", Color::Green),
        ("merged", Color::Magenta),
        ("↓9", Color::Yellow),
        ("▣ 2", Color::Green),
    ] {
        assert_eq!(cell_of(&screen, text).fg, color, "{text}");
    }
    // The selected row is tinted, but never inverted.
    let row = cell_of(&screen, "ops-7-limits");
    assert_eq!(row.bg, Color::Rgb(44, 50, 72));
    assert_eq!(row.fg, Color::Reset);
    assert!(!row.modifier.contains(Modifier::REVERSED));
    assert_eq!(cell_of(&screen, "▌").fg, Color::Cyan);
    assert_eq!(cell_of(&screen, "spike").bg, Color::Reset);
    let header = cell_of(&screen, "worktree  ");
    assert_eq!(header.fg, Color::DarkGray);
    assert_eq!(header.modifier, Modifier::BOLD);
}

#[test]
fn the_selection_moves_and_stays_inside() {
    let mut app = busy();
    assert_eq!(selected(&app), "ops-7-limits");
    press(&mut app, KeyCode::Up);
    assert_eq!(selected(&app), "ops-7-limits");
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Down);
    assert_eq!(selected(&app), "eng-12-login");
    press(&mut app, KeyCode::Char('k'));
    assert_eq!(selected(&app), "spike");
    for _ in 0..9 {
        press(&mut app, KeyCode::Down);
    }
    assert_eq!(selected(&app), "eng-4-prices");
}

#[test]
fn the_selection_jumps_to_groups_and_to_the_ends() {
    let mut app = busy();
    press(&mut app, KeyCode::Down);
    assert_eq!(selected(&app), "spike");
    press(&mut app, KeyCode::Char('['));
    assert_eq!(selected(&app), "spike");
    press(&mut app, KeyCode::Char(']'));
    assert_eq!(selected(&app), "eng-12-login");
    press(&mut app, KeyCode::Char(']'));
    assert_eq!(selected(&app), "eng-12-login");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('['));
    assert_eq!(selected(&app), "ops-7-limits");
    press(&mut app, KeyCode::End);
    assert_eq!(selected(&app), "eng-4-prices");
    press(&mut app, KeyCode::Home);
    assert_eq!(selected(&app), "ops-7-limits");
}

#[test]
fn grouping_keeps_the_selection_on_its_row() {
    let mut app = busy();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('g'));
    let by_category = [
        "eng-30-cart",
        "ops-7-limits",
        "eng-12-login",
        "eng-4-prices",
        "spike",
    ];
    assert_eq!(branches(&app), by_category);
    assert_eq!(selected(&app), "eng-12-login");
    // From there on it moves in the new order.
    press(&mut app, KeyCode::Down);
    assert_eq!(selected(&app), "eng-4-prices");
    press(&mut app, KeyCode::Char('g'));
    assert_eq!(selected(&app), "eng-4-prices");
}

#[test]
fn a_new_reading_keeps_the_selection() {
    let mut app = busy();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    let show = |app: &mut App, projects| {
        app.show(Snapshot {
            projects,
            ..Snapshot::default()
        });
    };
    show(&mut app, vec![shop()]);
    assert_eq!(selected(&app), "eng-12-login");
    // If it is gone, what took its place is selected.
    let mut shop = shop();
    shop.worktrees.remove(0);
    show(&mut app, vec![shop]);
    assert_eq!(selected(&app), "eng-30-cart");
    show(&mut app, Vec::new());
    assert_eq!(selected(&app), "");
}

#[test]
fn the_search_looks_at_projects_branches_keys_and_titles() {
    for (query, found) in [
        ("shop", &["eng-12-login", "eng-30-cart", "eng-4-prices"][..]),
        ("spike", &["spike"]),
        ("ENG-30", &["eng-30-cart"]),
        ("rate lim", &["ops-7-limits"]),
        ("shop empty", &["eng-30-cart"]),
        ("nowhere", &[]),
    ] {
        let mut app = busy();
        type_text(&mut app, &format!("/{query}"));
        assert_eq!(branches(&app), found, "{query}");
        assert_eq!(selected(&app), *found.first().unwrap_or(&""), "{query}");
    }
}

#[test]
fn enter_or_esc_keeps_the_filter_and_esc_then_clears_it() {
    for leave in [KeyCode::Enter, KeyCode::Esc] {
        let mut app = busy();
        type_text(&mut app, "/shopq");
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Down);
        assert_eq!(selected(&app), "eng-30-cart");
        press(&mut app, leave);
        assert_eq!(branches(&app).len(), 3);
        // Now the letters are keys again.
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(selected(&app), "eng-4-prices");

        press(&mut app, KeyCode::Esc);
        assert_eq!(branches(&app).len(), 5);
        assert_eq!(selected(&app), "eng-4-prices");
        assert_eq!(press(&mut app, KeyCode::Esc), None);
    }
}

#[test]
fn the_other_keys() {
    let mut app = busy();
    assert_eq!(press(&mut app, KeyCode::Char('r')), Some(Effect::Refresh));
    assert_eq!(press(&mut app, KeyCode::Char('q')), Some(Effect::Quit));
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.press(&ctrl_c, NOW), Some(Effect::Quit));
    // A message goes away by itself.
    let said = "That key is for the views with Issues";
    for key in ['a', 'f', 'C'] {
        assert_eq!(message(&mut app, KeyCode::Char(key)), said);
    }
    assert_eq!(self::said(&app, NOW + 5 * SECOND - 1), Some(said));
    assert_eq!(self::said(&app, NOW + 5 * SECOND), None);
}

#[test]
fn my_issues() {
    insta::assert_snapshot!(draw(&mut busy_issues()));
}

#[test]
fn my_issues_in_a_narrow_terminal() {
    insta::assert_snapshot!(draw_at(&mut busy_issues(), 90, NOW));
}

#[test]
fn my_issues_by_project() {
    let mut app = busy_issues();
    press(&mut app, KeyCode::Char('g'));
    insta::assert_snapshot!(draw(&mut app));
}

#[test]
fn everybodys_issues() {
    let mut app = busy_issues();
    press(&mut app, KeyCode::Char('a'));
    insta::assert_snapshot!(draw(&mut app));
}

#[test]
fn the_detail_layout_of_a_worktree() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    insta::assert_snapshot!(draw_detail(&mut app));
    // And back.
    press(&mut app, KeyCode::Char('v'));
    assert!(draw(&mut app).to_string().contains("fetched"));
    assert_eq!(selected(&app), "eng-12-login");
}

#[test]
fn the_detail_layout_of_an_issue_without_a_worktree() {
    let mut app = busy_issues();
    press(&mut app, KeyCode::Char('v'));
    insta::assert_snapshot!(draw_detail(&mut app));
}

/// Everybody's are fetched less often than mine, and can fail alone.
#[test]
fn the_pane_says_how_old_the_list_of_the_issue_is() {
    let mut app = busy_issues();
    press(&mut app, KeyCode::Char('a'));
    press(&mut app, KeyCode::Char('v'));
    let error = Error::new(Kind::Unavailable, "Linear is down");
    app.snapshot.projects[1].every_issue_refresh =
        Some(fixtures::failed(Some(NOW - 4 * MINUTE), error));
    for (key, age) in [
        ("ENG-41", "issues   ⚠ 12m ago"),
        // It isn't mine, but the usual refresh fetches it for its Worktree.
        ("ENG-30", "issues   ⚠ 12m ago"),
        ("ENG-44", "issues   4m ago Linear is down"),
    ] {
        while selected_key(&app) != key {
            press(&mut app, KeyCode::Down);
        }
        let screen = draw_detail(&mut app).to_string();
        assert!(screen.contains(age), "{key}:\n{screen}");
    }
}

#[test]
fn the_detail_layout_of_a_mismatch_in_a_small_terminal() {
    let mut merged = worktree("shop", "eng-30-cart");
    merged.issue = Some(issue("ENG-30", "Empty the cart", "Todo", StateKind::Open));
    merged.pr = Some(PullRequest {
        state: PrState::Merged,
        ..fixtures::pr()
    });
    let mut app = detail(project("shop", vec![merged]));
    insta::assert_snapshot!(draw_in(&mut app, (90, 24), NOW));
}

#[test]
fn a_mismatch_shows_only_for_a_stored_link() {
    let with = |issue_kind, pr: Option<PrState>, change: fn(&mut Worktree)| {
        let mut worktree = worktree("shop", "eng-30-cart");
        worktree.issue = Some(issue("ENG-30", "Empty the cart", "Some state", issue_kind));
        worktree.pr = pr.map(|state| PullRequest {
            state,
            ..fixtures::pr()
        });
        change(&mut worktree);
        let screen = draw_detail(&mut detail(project("shop", vec![worktree]))).to_string();
        let mut lines = screen.lines();
        let line = lines.find_map(|line| Some(line.split_once("⚠ The ")?.1.to_owned()));
        line.map(|line| line.trim_end_matches(['"', ' ']).to_owned())
    };
    let shows = |found: Option<String>, text: &str| assert_eq!(found.as_deref(), Some(text));
    let same = |_: &mut Worktree| {};
    let unmerged = |worktree: &mut Worktree| worktree.git.has_unmerged_commits = true;

    shows(
        with(StateKind::Started, Some(PrState::Merged), same),
        "PR was merged, but the Issue isn't done",
    );
    shows(
        with(StateKind::Open, Some(PrState::Closed), same),
        "PR was closed without merging, but the Issue isn't done or cancelled",
    );
    shows(
        with(StateKind::Cancelled, Some(PrState::Open), same),
        "Issue is done or cancelled, but the PR is still open",
    );
    shows(
        with(StateKind::Done, None, unmerged),
        "Issue is done, but there are commits outside the default branch and no PR",
    );

    assert_eq!(with(StateKind::Done, None, same), None);
    let guess = |worktree: &mut Worktree| worktree.issue.as_mut().unwrap().guess = true;
    assert_eq!(with(StateKind::Open, Some(PrState::Merged), guess), None);
    // There can be a PR that the Forge didn't tell about.
    let failed = |worktree: &mut Worktree| {
        worktree.git.has_unmerged_commits = true;
        worktree.pr_lookup = PrLookup::Failed {
            error: Error::new(Kind::Unavailable, "GitHub can't be reached"),
        };
    };
    assert_eq!(with(StateKind::Done, None, failed), None);
}

#[test]
fn a_long_mismatch_goes_on_in_the_next_line() {
    let mut done = worktree("shop", "eng-30-cart");
    done.issue = Some(issue("ENG-30", "Empty the cart", "Done", StateKind::Done));
    done.git.has_unmerged_commits = true;
    let mut app = detail(project("shop", vec![done]));
    let screen = draw_in(&mut app, (90, 24), NOW).to_string();
    let words: Vec<&str> = screen.split(['"', '\n', ' ', '│']).collect();
    let words: Vec<&str> = words.into_iter().filter(|word| !word.is_empty()).collect();
    let text = words.join(" ");
    assert!(
        text.contains("outside the default branch and no PR"),
        "{screen}"
    );
}

/// The view of the account with ENG-12 selected, which has these Worktrees.
fn issue_with(worktrees: Vec<Worktree>) -> App {
    let mut row = project("shop", worktrees);
    let (title, state) = ("Fix the login", "Started");
    row.issues = vec![listed("ENG-12", title, state, StateKind::Started)];
    let mut app = detail(row);
    press(&mut app, KeyCode::Tab);
    app
}

#[test]
fn an_issue_is_about_its_worktree_with_a_pr() {
    let worktree = |branch: &str| Worktree {
        issue: Some(issue(
            "ENG-12",
            "Fix the login",
            "Started",
            StateKind::Started,
        )),
        ..worktree("shop", branch)
    };
    let merged = |branch: &str| Worktree {
        pr: Some(PullRequest {
            state: PrState::Merged,
            ..fixtures::pr()
        }),
        ..worktree(branch)
    };
    let mut app = issue_with(vec![worktree("one"), merged("two"), merged("three")]);
    let screen = draw_detail(&mut app).to_string();
    assert!(screen.contains("⎇ two"), "{screen}");
    assert!(screen.contains("⚠ The PR was merged"), "{screen}");
    assert!(screen.contains("⚠ three: The PR was merged"), "{screen}");
    assert!(matches!(
        press(&mut app, KeyCode::Char('o')),
        Some(Effect::Browse(_))
    ));

    // That one can have a PR, so nobody knows that there is none.
    let failed = Worktree {
        pr_lookup: PrLookup::Failed {
            error: Error::new(Kind::Unavailable, "GitHub can't be reached"),
        },
        ..worktree("two")
    };
    let mut app = issue_with(vec![worktree("one"), failed]);
    let said = message(&mut app, KeyCode::Char('o'));
    assert_eq!(said, "The Forge couldn't be read: GitHub can't be reached");
}

#[test]
fn the_issues_are_mine_or_everybodys() {
    let mut app = busy_issues();
    let mine = ["ENG-41", "OPS-9", "ENG-12", "OPS-7"];
    assert_eq!(keys(&app), mine);
    let toggle = |app: &mut App| press(app, KeyCode::Char('a'));
    assert_eq!(toggle(&mut app), Some(Effect::ShowEveryIssue(true)));
    // Mine stay first in their state, and none is there twice.
    let everybodys = ["ENG-41", "OPS-9", "ENG-30", "ENG-44", "ENG-12", "OPS-7"];
    assert_eq!(keys(&app), everybodys);
    assert_eq!(toggle(&mut app), Some(Effect::ShowEveryIssue(false)));
    assert_eq!(keys(&app), mine);
}

#[test]
fn the_issues_can_be_only_those_with_or_without_a_worktree() {
    let mut app = busy_issues();
    press(&mut app, KeyCode::Char('a'));
    press(&mut app, KeyCode::Char('f'));
    // Also with a guess.
    assert_eq!(keys(&app), ["ENG-30", "ENG-12", "OPS-7"]);
    assert!(draw(&mut app).to_string().contains("lab 3"));
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(keys(&app), ["ENG-41", "OPS-9", "ENG-44"]);
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(keys(&app).len(), 6);
}

#[test]
fn the_issues_can_be_only_those_of_the_current_cycle() {
    let mut app = busy_issues();
    let set = |app: &mut App, project: usize, issue: usize, is_in: bool| {
        let issue = &mut app.snapshot.projects[project].issues[issue];
        issue.details.is_in_current_cycle = Some(is_in);
    };
    set(&mut app, 0, 1, true);
    set(&mut app, 1, 1, false);
    assert!(draw(&mut app).to_string().contains(" C  cycle "));
    press(&mut app, KeyCode::Char('C'));
    // Neither those outside it nor those of a team without cycles.
    assert_eq!(keys(&app), ["OPS-7"]);
    let screen = draw(&mut app).to_string();
    assert!(
        screen.contains("lab 1  mine, in the current cycle"),
        "{screen}"
    );

    // It goes together with the other filter.
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(keys(&app), ["OPS-7"]);
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(keys(&app), [""; 0]);
    assert!(
        draw(&mut app)
            .to_string()
            .contains("No Issues with this filter")
    );
    press(&mut app, KeyCode::Char('f'));

    press(&mut app, KeyCode::Char('C'));
    assert_eq!(keys(&app).len(), 4);
}

#[test]
fn the_config_can_start_with_the_current_cycle() {
    let mut app = make_busy(app_with("[dashboard]\ncurrent_cycle = true\n"));
    press(&mut app, KeyCode::Tab);
    // Nothing is known about a cycle yet.
    assert_eq!(keys(&app).len(), 4);
    let mut projects = vec![api(), shop()];
    projects[0].issues[1].details.is_in_current_cycle = Some(true);
    app.show(Snapshot {
        projects,
        ..Snapshot::default()
    });
    assert_eq!(keys(&app), ["OPS-7"]);
    press(&mut app, KeyCode::Char('C'));
    assert_eq!(keys(&app).len(), 4);
}

#[test]
fn an_account_without_a_current_cycle_keeps_all_its_issues() {
    let mut app = with_accounts();
    for project in &mut app.snapshot.projects {
        if project.uses("lab") {
            for issue in &mut project.issues {
                issue.details.is_in_current_cycle = Some(false);
            }
        }
    }
    press(&mut app, KeyCode::Tab);
    let all = keys(&app).len();
    let said = "There is no current cycle here";
    assert_eq!(message(&mut app, KeyCode::Char('C')), said);
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Char('C'));
    assert_eq!(keys(&app), [""; 0]);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(keys(&app).len(), all);
    assert!(!draw(&mut app).to_string().contains("in the current cycle"));
}

#[test]
fn every_view_counts_what_the_search_found() {
    let mut app = busy();
    assert!(draw(&mut app).to_string().contains(" Worktrees 5   lab 4 "));
    type_text(&mut app, "/eng");
    press(&mut app, KeyCode::Enter);
    assert!(draw(&mut app).to_string().contains(" Worktrees 3   lab 2 "));
    press(&mut app, KeyCode::Tab);
    assert_eq!(keys(&app), ["ENG-41", "ENG-12"]);
}

#[test]
fn each_view_keeps_its_selection() {
    let mut app = busy();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Tab);
    assert_eq!(selected_key(&app), "ENG-41");
    for _ in 0..3 {
        press(&mut app, KeyCode::Down);
    }
    press(&mut app, KeyCode::Tab);
    assert_eq!(selected(&app), "spike");
    press(&mut app, KeyCode::Tab);
    assert_eq!(selected_key(&app), "OPS-7");
}

#[test]
fn an_issue_with_several_worktrees_shows_the_one_with_a_stored_link() {
    let link = |guess| {
        let mut link = issue("ENG-12", "Fix the login", "Started", StateKind::Started);
        (link.guess, link.shared) = (guess, true);
        Some(link)
    };
    let guessed = Worktree {
        issue: link(true),
        ..worktree("shop", "eng-12-old")
    };
    let stored = Worktree {
        issue: link(false),
        ..worktree("shop", "login")
    };
    let mut row = project("shop", vec![guessed, stored]);
    row.issues = vec![listed(
        "ENG-12",
        "Fix the login",
        "Started",
        StateKind::Started,
    )];
    let mut app = app();
    app.show(Snapshot {
        projects: vec![row],
        ..Snapshot::default()
    });
    // Below the title, with the guess marked.
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("~ENG-12 shared · Started"), "{screen}");
    assert!(screen.contains(" ENG-12 shared · Started"), "{screen}");
    press(&mut app, KeyCode::Tab);
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("login +1"), "{screen}");
    press(&mut app, KeyCode::Char('v'));
    let screen = draw_detail(&mut app).to_string();
    assert!(screen.contains("with eng-12-old"), "{screen}");
}

#[test]
fn more_worktrees_show_after_a_branch_that_is_cut_off() {
    let link = || {
        Some(issue(
            "ENG-12",
            "Fix the login",
            "Started",
            StateKind::Started,
        ))
    };
    let branches = [
        "eng-12-the-login-of-everybody-who-cannot-get-in",
        "eng-12-old",
    ];
    let worktrees = branches.map(|branch| Worktree {
        issue: link(),
        ..worktree("shop", branch)
    });
    let mut row = project("shop", worktrees.into());
    row.issues = vec![listed(
        "ENG-12",
        "Fix the login",
        "Started",
        StateKind::Started,
    )];
    let mut app = app();
    app.show(Snapshot {
        projects: vec![row],
        ..Snapshot::default()
    });
    press(&mut app, KeyCode::Tab);
    let screen = draw_at(&mut app, 90, NOW).to_string();
    assert!(screen.contains("… +1 "), "{screen}");
}

/// Three Projects with the same scope of a Tracker, and one with its own. ENG-1 has no
/// Worktree, and ENG-2 has these. The view of their account, by Project.
fn sharing(worktrees: [Vec<Worktree>; 3]) -> App {
    let names = ["one", "two", "three"].into_iter().zip(worktrees);
    let mut projects: Vec<Row> = names
        .map(|(name, worktrees)| {
            let mut row = project(name, worktrees);
            row.scope = vec!["ENG".to_owned()];
            row.issues = vec![
                listed("ENG-1", "Gift cards", "Todo", StateKind::Open),
                listed("ENG-2", "Refunds", "Todo", StateKind::Open),
            ];
            row.every_issue = vec![listed("ENG-3", "Returns", "Todo", StateKind::Open)];
            row
        })
        .collect();
    projects.push(api());
    let mut app = app();
    app.show(Snapshot {
        projects,
        ..Snapshot::default()
    });
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Char('g'));
    app
}

fn refunds(project: &str, guess: bool) -> Worktree {
    let mut link = issue("ENG-2", "Refunds", "Todo", StateKind::Open);
    link.guess = guess;
    Worktree {
        issue: Some(link),
        ..worktree(project, "eng-2-refunds")
    }
}

#[test]
fn an_issue_that_projects_share_is_there_once() {
    let mut app = sharing([vec![], vec![refunds("two", false)], vec![]]);
    insta::assert_snapshot!(draw(&mut app));
    press(&mut app, KeyCode::Char('a'));
    assert_eq!(keys(&app), ["ENG-2", "OPS-9", "OPS-7", "ENG-1", "ENG-3"]);
    let screen = draw(&mut app).to_string();
    assert!(screen.contains(" lab 5 "), "{screen}");
    assert!(screen.contains("one, two, three  2 issues"), "{screen}");
    // Also if the last refresh of one of them didn't know yet that it is mine.
    app.snapshot.projects[0].every_issue = app.snapshot.projects[0].issues.drain(..1).collect();
    app.snapshot.projects[0]
        .every_issue
        .push(listed("ENG-3", "Returns", "Todo", StateKind::Open));
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("one, two, three  2 issues"), "{screen}");
    press(&mut app, KeyCode::Char('g'));
    assert!(draw(&mut app).to_string().contains("3 Projects"));

    // It isn't without a Worktree because of the Projects that have none.
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(keys(&app), ["ENG-2", "OPS-7"]);
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(keys(&app), ["ENG-1", "OPS-9", "ENG-3"]);
    // Each of their names finds it.
    type_text(&mut app, "/three");
    assert_eq!(keys(&app), ["ENG-1", "ENG-3"]);
}

#[test]
fn the_same_key_in_another_tracker_is_another_issue() {
    let mut app = sharing([vec![refunds("one", false)], vec![], vec![]]);
    let other = &mut app.snapshot.projects[2].issues[1];
    other.details.url = "https://linear.app/other/issue/ENG-2".to_owned();
    assert_eq!(keys(&app).iter().filter(|key| **key == "ENG-2").count(), 2);
}

#[test]
fn the_pane_of_an_issue_that_projects_share() {
    let merged = Worktree {
        pr: Some(PullRequest {
            state: PrState::Merged,
            ..fixtures::pr()
        }),
        ..refunds("two", false)
    };
    let mut app = sharing([
        vec![refunds("one", true)],
        vec![merged],
        vec![refunds("three", false)],
    ]);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char('v'));
    let screen = draw_detail(&mut app).to_string();
    assert_eq!(selected_key(&app), "ENG-2");
    // The stored link with the PR, and not the guess of the first Project.
    assert!(screen.contains("two · ~/two.eng-2-refunds"), "{screen}");
    assert!(screen.contains("eng-2-refunds in three"), "{screen}");
    assert!(screen.contains("eng-2-refunds in one"), "{screen}");

    while selected_key(&app) != "ENG-1" {
        press(&mut app, KeyCode::Down);
    }
    let screen = draw_detail(&mut app).to_string();
    assert!(screen.contains("for any of one, two, three"), "{screen}");
}

#[test]
fn the_selection_stays_on_an_issue_that_gets_a_worktree() {
    let mut app = sharing([vec![], vec![], vec![]]);
    while selected_key(&app) != "ENG-2" {
        press(&mut app, KeyCode::Down);
    }
    let after = sharing([vec![], vec![refunds("two", false)], vec![]]);
    app.show(after.snapshot);
    assert_eq!(selected_key(&app), "ENG-2");
    assert_eq!(selected(&app), "eng-2-refunds");
}

#[test]
fn the_pr_and_the_issue_open_in_the_browser() {
    let pr = "https://github.com/acme/shop/pull/51";
    let issue = |key: &str| format!("https://linear.app/acme/issue/{key}");
    let browse = |url: &str| Some(Effect::Browse(url.to_owned()));
    let mut app = busy();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert_eq!(selected(&app), "eng-12-login");
    assert_eq!(press(&mut app, KeyCode::Char('o')), browse(pr));
    assert_eq!(said(&app, NOW), Some(&*format!("Opening {pr}")));
    assert_eq!(
        press(&mut app, KeyCode::Char('O')),
        browse(&issue("ENG-12"))
    );

    let mut app = busy_issues();
    assert_eq!(
        press(&mut app, KeyCode::Char('O')),
        browse(&issue("ENG-41"))
    );
    let said = message(&mut app, KeyCode::Char('o'));
    assert_eq!(said, "This Issue has no Worktree, so it has no PR");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert_eq!(press(&mut app, KeyCode::Char('o')), browse(pr));
}

#[test]
fn without_a_pr_or_an_issue_the_keys_say_why() {
    let error = || Error::new(Kind::Unavailable, "GitHub can't be reached");
    let failed = PrLookup::Failed { error: error() };
    for (lookup, last_error, said) in [
        (PrLookup::Done, None, "No PR for this branch"),
        (
            PrLookup::NoForge,
            None,
            "No PR for this branch: moira knows no Forge for its Project",
        ),
        (
            failed,
            None,
            "The Forge couldn't be read: GitHub can't be reached",
        ),
        (
            PrLookup::Never,
            Some(error()),
            "The Forge couldn't be read: GitHub can't be reached",
        ),
        (
            PrLookup::Never,
            None,
            "The PR of this branch isn't fetched yet",
        ),
    ] {
        let mut spike = worktree("shop", "spike");
        spike.pr_lookup = lookup;
        let mut row = project("shop", vec![spike]);
        row.forge = Some(LastRefresh {
            error: last_error,
            ..LastRefresh::default()
        });
        let mut app = detail(row);
        assert_eq!(message(&mut app, KeyCode::Char('o')), said);
        // The pane says the same, but nothing about a push.
        let screen = draw_detail(&mut app).to_string().to_lowercase();
        assert!(!screen.contains("push"), "{screen}");
        let said = message(&mut app, KeyCode::Char('O'));
        assert_eq!(said, "This Worktree has no Issue");
    }

    let mut unknown = worktree("shop", "eng-1-x");
    unknown.issue = Some(issue("ENG-1", "", "", StateKind::Open));
    unknown.issue.as_mut().unwrap().details = None;
    let mut app = detail(project("shop", vec![unknown]));
    let said = message(&mut app, KeyCode::Char('O'));
    assert_eq!(said, "ENG-1 isn't fetched yet");
    // Nothing to open at all.
    let mut app = self::app();
    assert_eq!(message(&mut app, KeyCode::Char('o')), "");
}

#[test]
fn the_config_changes_the_keys() {
    let mut app = make_busy(app_with(
        "\
[keys.common]
down = \"t\"
quit = \"Q\"
[keys.dashboard]
quit = \"ctrl-q\"
open = \"l\"
open_pr = \"p\"
switch_view = \"w\"
switch_layout = \"L\"
toggle_every_issue = \"e\"
",
    ));
    // The keys from before do nothing now.
    for key in ['j', 'v', 'o', 'q', 'Q'] {
        assert_eq!(press(&mut app, KeyCode::Char(key)), None);
    }
    assert_eq!(selected(&app), "ops-7-limits");
    assert!(said(&app, NOW).is_none());

    press(&mut app, KeyCode::Char('t'));
    assert_eq!(selected(&app), "spike");
    let said = message(&mut app, KeyCode::Char('p'));
    assert_eq!(said, "No PR for this branch");
    press(&mut app, KeyCode::Char('w'));
    let every = press(&mut app, KeyCode::Char('e'));
    assert_eq!(every, Some(Effect::ShowEveryIssue(true)));
    // Of two tables, the one of the screen wins.
    let quit = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert_eq!(app.press(&quit, NOW), Some(Effect::Quit));

    // What the screen says about the keys follows.
    let screen = draw_at(&mut app, 140, NOW + MINUTE).to_string();
    for text in ["l to start", " w  view", " p  PR", " ctrl-q  quit"] {
        assert!(screen.contains(text), "{text}:\n{screen}");
    }
    press(&mut app, KeyCode::Char('L'));
    assert!(draw_detail(&mut app).to_string().contains("Tab & sync"));
}

#[test]
fn a_failure_of_everybodys_issues_is_said_once() {
    let mut app = busy_issues();
    let error = || Error::new(Kind::Unavailable, "Linear can't be reached");
    app.snapshot.projects[1]
        .every_issue_refresh
        .as_mut()
        .unwrap()
        .error = Some(error());
    assert_eq!(app.notes(), [""; 0]);
    press(&mut app, KeyCode::Char('a'));
    assert_eq!(
        app.notes(),
        ["every Issue of shop: Linear can't be reached"]
    );
    // My Issues failed for the same reason.
    app.snapshot.projects[1].tracker.as_mut().unwrap().error = Some(error());
    let mut source = fixtures::source(false);
    source.error = Some(error());
    app.snapshot.sources = vec![source];
    assert_eq!(app.notes(), ["lab (Orbit): Linear can't be reached"]);
}

#[test]
fn a_long_list_scrolls_with_the_selection() {
    let worktrees = (10..40).map(|number| worktree("shop", &format!("branch-{number}")));
    let mut app = app();
    app.show(Snapshot {
        projects: vec![project("shop", worktrees.collect())],
        ..Snapshot::default()
    });
    for _ in 0..20 {
        press(&mut app, KeyCode::Down);
    }
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("▌ branch-30"), "{screen}");
    assert!(!screen.contains("branch-10"), "{screen}");
    for _ in 0..20 {
        press(&mut app, KeyCode::Up);
    }
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("▌ branch-10"), "{screen}");
    // With the title of its group.
    assert!(screen.contains("30 worktrees"), "{screen}");
}

/// The line of the screen that has this text first.
fn line_of(screen: &TestBackend, text: &str) -> u16 {
    let lines = screen.to_string();
    let at = lines.lines().position(|line| line.contains(text));
    let at = at.unwrap_or_else(|| panic!("{text} isn't on the screen:\n{screen}"));
    u16::try_from(at).unwrap()
}

#[test]
fn the_selection_covers_both_lines_of_a_row() {
    let screen = draw(&mut busy());
    let top = line_of(&screen, "ops-7-limits");
    assert_eq!(line_of(&screen, "OPS-7 · Doing"), top + 1);
    let buffer = screen.buffer();
    for y in [top, top + 1] {
        assert_eq!(buffer[(1, y)].symbol(), "▌");
        for x in 1..buffer.area.width - 1 {
            assert_eq!(buffer[(x, y)].bg, Color::Rgb(44, 50, 72), "{x} {y}");
        }
    }
    assert_eq!(buffer[(1, top + 2)].bg, Color::Reset);
}

#[test]
fn the_title_of_a_group_is_grey_across_the_whole_width() {
    let screen = draw(&mut busy());
    let title = line_of(&screen, "▾ shop");
    // Right below the row before it.
    assert_eq!(line_of(&screen, "spike"), title - 2);
    let buffer = screen.buffer();
    for x in 1..buffer.area.width - 1 {
        assert_eq!(buffer[(x, title)].bg, Color::Rgb(28, 28, 36), "{x}");
    }
}

#[test]
fn what_says_nothing_is_left_out() {
    let screen = draw(&mut busy());
    let text = screen.to_string();
    assert!(!text.contains('–'), "{text}");
    // Of the Tracker of api, which is new enough.
    assert!(!text.contains("3m"), "{text}");
    assert_eq!(text.matches("⚠ 12m").count(), 3, "{text}");
    assert!(text.contains("no issue"), "{text}");
    // An empty line would look like a gap.
    assert_eq!(line_of(&screen, "clean"), line_of(&screen, "spike") + 1);
    assert_eq!(cell_of(&screen, "clean").fg, Color::DarkGray);
}

#[test]
fn the_selected_row_is_whole_in_a_small_terminal() {
    let worktrees = (10..40).map(|number| worktree("shop", &format!("branch-{number}")));
    let mut app = app();
    app.show(Snapshot {
        projects: vec![project("shop", worktrees.collect())],
        ..Snapshot::default()
    });
    let is_whole = |screen: &TestBackend, number: u16| {
        let top = line_of(screen, &format!("▌ branch-{number}"));
        assert_eq!(line_of(screen, "▌ clean"), top + 1, "{screen}");
        // The names of the columns stay.
        assert_eq!(line_of(screen, "worktree"), 4, "{screen}");
    };
    for number in 10..40 {
        // With room for three lines of rows.
        is_whole(&draw_in(&mut app, (130, 10), NOW), number);
        press(&mut app, KeyCode::Down);
    }
    for _ in 0..30 {
        press(&mut app, KeyCode::Up);
    }
    let screen = draw_in(&mut app, (130, 10), NOW);
    is_whole(&screen, 10);
    // With the title of its group.
    assert!(screen.to_string().contains("30 worktrees"), "{screen}");
    // Which gives way when there is only room for the row.
    let screen = draw_in(&mut app, (130, 9), NOW);
    is_whole(&screen, 10);
    assert!(!screen.to_string().contains("30 worktrees"), "{screen}");
}

/// This Project uses another account.
fn with_account(account: &str, mut row: Row) -> Row {
    row.account = Some(account.to_owned());
    row
}

/// The accounts `lab`, of `busy`, and `home` and `work`, each with a Project.
fn with_accounts() -> App {
    show_accounts(app())
}

fn show_accounts(mut app: App) -> App {
    app.show(accounts());
    app
}

fn accounts() -> Snapshot {
    let mut home = with_account("home", project("garden", Vec::new()));
    home.issues = vec![
        listed("#7", "Plant a tree", "Todo", StateKind::Open),
        listed("#9", "Cut the hedge", "Doing", StateKind::Started),
    ];
    home.every_issue = vec![listed("#8", "Buy seeds", "Todo", StateKind::Open)];
    let work = with_account("work", project("empty", Vec::new()));
    Snapshot {
        projects: vec![api(), work, home, shop()],
        ..Snapshot::default()
    }
}

fn view(app: &App) -> &str {
    match &app.view {
        View::Worktrees => "Worktrees",
        View::Tracker(account) => account,
    }
}

/// The titles and keys of the groups of a Tracker view by state.
fn states(app: &App) -> Vec<(&str, Vec<&str>)> {
    let groups = app.groups().into_iter();
    groups
        .map(|group| {
            let Title::State(state) = &group.title else {
                panic!("it isn't by state");
            };
            (state.name, group.rows.iter().map(key).collect())
        })
        .collect()
}

#[test]
fn each_account_in_use_has_a_view() {
    let mut app = with_accounts();
    let mut visit = |code| {
        let mut visit = || {
            press(&mut app, code);
            view(&app).to_owned()
        };
        [visit(), visit(), visit(), visit()]
    };
    // By name, also without an Issue, and around the ends.
    assert_eq!(visit(KeyCode::Tab), ["home", "lab", "work", "Worktrees"]);
    assert_eq!(
        visit(KeyCode::BackTab),
        ["work", "lab", "home", "Worktrees"]
    );
    assert_eq!(said(&app, NOW), None);
}

#[test]
fn the_config_can_order_the_views() {
    let accounts = "[tracker.work]\nkind = \"github\"\n[tracker.lab]\nkind = \"github\"\n\
                    [tracker.unused]\nkind = \"github\"\n";
    let order = |order: &str| {
        let config = format!("{accounts}[dashboard]\nview_order = {order}\n");
        let mut app = show_accounts(app_with(&config));
        assert_eq!(view(&app), "Worktrees");
        let mut visit = || {
            press(&mut app, KeyCode::Tab);
            view(&app).to_owned()
        };
        [visit(), visit(), visit(), visit()]
    };
    // An account that no Project uses has no view.
    assert_eq!(
        order("[\"work\", \"unused\", \"Worktrees\", \"lab\"]"),
        ["lab", "home", "work", "Worktrees"]
    );
    // The others come last, in their usual order.
    assert_eq!(order("[\"work\"]"), ["home", "lab", "work", "Worktrees"]);
}

#[test]
fn it_starts_in_the_first_view_or_the_one_asked_for() {
    let start = |config: &str, name: Option<&str>| {
        let mut app = app_with(config);
        let snapshot = accounts();
        app.start_in(name, &snapshot)
            .map_err(|error| error.message)?;
        app.show(snapshot);
        Ok::<_, String>(view(&app).to_owned())
    };
    let config = "[tracker.work]\nkind = \"github\"\n[tracker.unused]\nkind = \"github\"\n\
                  [dashboard]\nview_order = [\"unused\", \"work\"]\n";
    assert_eq!(start("", None).unwrap(), "Worktrees");
    assert_eq!(start(config, None).unwrap(), "work");
    assert_eq!(start(config, Some("home")).unwrap(), "home");
    assert_eq!(start(config, Some("Worktrees")).unwrap(), "Worktrees");
    assert_eq!(
        start(config, Some("unused")).unwrap_err(),
        "there is no view \"unused\", use one of work, worktrees, home, lab"
    );
}

#[test]
fn without_an_account_there_are_only_the_worktrees() {
    let mut row = shop();
    row.account = None;
    let mut app = app();
    app.show(Snapshot {
        projects: vec![row],
        ..Snapshot::default()
    });
    let hint = "No Project has a Tracker yet. Give one an account and a scope in config.toml.";
    for key in [KeyCode::Tab, KeyCode::BackTab] {
        assert_eq!(message(&mut app, key), hint);
        assert_eq!(view(&app), "Worktrees");
    }
}

#[test]
fn a_view_that_goes_away_leaves_the_worktrees() {
    let mut app = with_accounts();
    press(&mut app, KeyCode::Tab);
    let show = |app: &mut App, projects| {
        app.show(Snapshot {
            projects,
            ..Snapshot::default()
        });
        view(app).to_owned()
    };
    let home = || with_account("home", project("other", Vec::new()));
    assert_eq!(show(&mut app, vec![api(), home()]), "home");
    assert_eq!(show(&mut app, vec![api(), shop()]), "Worktrees");
    assert_eq!(selected(&app), "ops-7-limits");
}

#[test]
fn an_issue_that_two_accounts_list_is_in_both_views() {
    // Only the Project of the other account has a Worktree for ENG-2.
    let mut app = sharing([vec![], vec![refunds("two", false)], vec![]]);
    let mut projects = std::mem::take(&mut app.snapshot.projects);
    projects[1].account = Some("work".to_owned());
    projects[1].issues[1].details.kind = StateKind::Started;
    app.show(Snapshot {
        projects,
        ..Snapshot::default()
    });
    press(&mut app, KeyCode::Char('g'));
    // The Project of the row decides the kind, whose view it is.
    let todo = |keys: &[&'static str]| ("Todo", keys.to_vec());
    let doing = ("Doing", vec!["OPS-7"]);
    assert_eq!(
        states(&app),
        [todo(&["ENG-1", "OPS-9"]), todo(&["ENG-2"]), doing]
    );
    let names = |app: &App, wanted| {
        let mut rows = app.groups().into_iter().flat_map(|group| group.rows);
        let row = rows.find(|shown| key(shown) == wanted).unwrap();
        shown::names(&row.projects)
    };
    assert_eq!(names(&app, "ENG-1"), "one, three");
    press(&mut app, KeyCode::Tab);
    assert_eq!(view(&app), "work");
    assert_eq!(states(&app), [todo(&["ENG-1"]), todo(&["ENG-2"])]);
    assert_eq!(names(&app, "ENG-1"), "two");
}

#[test]
fn the_project_of_the_worktree_decides_the_kind_also_of_an_issue_it_does_not_list() {
    let show = |kind| {
        let mut own = refunds("two", false);
        let details = own.issue.as_mut().unwrap().details.as_mut();
        details.unwrap().kind = kind;
        let mut app = sharing([vec![], vec![own], vec![]]);
        app.snapshot.projects[1].issues.remove(1);
        press(&mut app, KeyCode::Char('g'));
        app
    };
    let todo = |keys: &[&'static str]| ("Todo", keys.to_vec());
    let doing = ("Doing", vec!["OPS-7"]);
    let app = show(StateKind::Started);
    let started = states(&app);
    assert_eq!(started[0], todo(&["ENG-1", "OPS-9"]));
    assert!(started.contains(&todo(&["ENG-2"])), "{started:?}");
    // It isn't shown because it is done there.
    let app = show(StateKind::Done);
    assert_eq!(states(&app), [todo(&["ENG-1", "OPS-9"]), doing]);
}

#[test]
fn issues_are_grouped_by_the_name_and_kind_of_their_state() {
    let mut row = project("shop", Vec::new());
    let at = |key: &str, state: &str, kind, position: Option<f64>| {
        let mut issue = listed(key, "", state, kind);
        issue.details.position = position.map(Position::new);
        issue
    };
    let (open, started) = (StateKind::Open, StateKind::Started);
    row.issues = vec![
        at("A-1", "Later", open, None),
        at("A-2", "Review", started, Some(9.0)),
        at("A-3", "Zero", open, Some(3.0)),
        at("A-4", "Doing", started, Some(5.0)),
        // Another team has it before "Doing".
        at("A-5", "REVIEW", started, Some(4.0)),
        at("A-6", "Also", open, Some(3.0)),
        // As `state_map` can have it.
        at("A-7", "Review", open, Some(1.0)),
        at("A-8", "Review", started, None),
        at("A-9", "Behind", open, None),
    ];
    let mut app = app();
    app.show(Snapshot {
        projects: vec![row],
        ..Snapshot::default()
    });
    press(&mut app, KeyCode::Tab);
    assert_eq!(
        states(&app),
        [
            ("Review", vec!["A-7"]),
            ("Also", vec!["A-6"]),
            ("Zero", vec!["A-3"]),
            ("Behind", vec!["A-9"]),
            ("Later", vec!["A-1"]),
            ("Review", vec!["A-2", "A-5", "A-8"]),
            ("Doing", vec!["A-4"]),
        ]
    );
    let screen = draw_in(&mut app, (130, 40), NOW);
    assert_eq!(cell_of(&screen, "● Review").fg, Color::Blue);
    assert_eq!(cell_of(&screen, "● Doing").fg, Color::Yellow);
}

#[test]
fn tracker_views_share_their_grouping_and_filters() {
    let mut app = with_accounts();
    let is_by_state = |app: &App| app.grouping() == Grouping::State;
    assert!(!is_by_state(&app));
    press(&mut app, KeyCode::Tab);
    assert!(is_by_state(&app));
    press(&mut app, KeyCode::Char('g'));
    press(&mut app, KeyCode::Char('a'));
    assert_eq!(keys(&app), ["#7", "#9", "#8"]);
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Tab);
    assert!(!is_by_state(&app));
    // By Project, everybody's and only those with a Worktree.
    assert_eq!(keys(&app), ["OPS-7", "ENG-12", "ENG-30"]);
    press(&mut app, KeyCode::Char('g'));
    press(&mut app, KeyCode::BackTab);
    assert!(is_by_state(&app));
    press(&mut app, KeyCode::BackTab);
    assert!(!is_by_state(&app));
}

#[test]
fn the_search_holds_for_every_view_and_the_selection_for_one() {
    let mut app = with_accounts();
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Down);
    assert_eq!(selected_key(&app), "#9");
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Down);
    assert_eq!(selected_key(&app), "OPS-9");
    press(&mut app, KeyCode::BackTab);
    assert_eq!(selected_key(&app), "#9");
    type_text(&mut app, "/the");
    press(&mut app, KeyCode::Enter);
    assert_eq!(keys(&app), ["#9"]);
    press(&mut app, KeyCode::Tab);
    assert_eq!(keys(&app), ["OPS-9", "ENG-12"]);
    assert_eq!(selected_key(&app), "OPS-9");
}

#[test]
fn each_view_scrolls_by_itself() {
    let mut app = with_accounts();
    let draw_low = |app: &mut App| {
        // With room for four lines of the table.
        draw_in(app, (130, 11), NOW);
        app.scrolled()
    };
    for _ in 0..4 {
        press(&mut app, KeyCode::Down);
    }
    let scrolled = draw_low(&mut app);
    assert!(scrolled > 0);
    // The selected row alone wouldn't need that any more.
    press(&mut app, KeyCode::Up);
    assert_eq!(draw_low(&mut app), scrolled);
    press(&mut app, KeyCode::Tab);
    assert_eq!(draw_low(&mut app), 0);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(draw_low(&mut app), scrolled);
}

/// `with_accounts` in the view of `home`, whose last refresh failed.
fn failing() -> App {
    let mut app = with_accounts();
    let error = Error::new(Kind::Auth, "GitHub rejected the token");
    let mut source = fixtures::source(false);
    source.source.name = "home".to_owned();
    source.error = Some(error);
    app.snapshot.sources = vec![source];
    press(&mut app, KeyCode::Tab);
    app
}

#[test]
fn an_account_that_fails() {
    let mut app = failing();
    let screen = draw(&mut app);
    insta::assert_snapshot!(screen);
    assert_eq!(cell_of(&screen, "⚠ 2").fg, Color::Red);
    // Also from another view.
    press(&mut app, KeyCode::Tab);
    let screen = draw(&mut app);
    assert_eq!(cell_of(&screen, "⚠ 2").fg, Color::Red);
    assert!(
        screen.to_string().contains(" home ⚠ 2   lab 4 "),
        "{screen}"
    );
}

#[test]
fn an_account_that_fails_only_for_everybodys_issues() {
    let mut app = busy_issues();
    let error = Error::new(Kind::Unavailable, "Linear can't be reached");
    let every = &mut app.snapshot.projects[1].every_issue_refresh;
    every.as_mut().unwrap().error = Some(error);
    assert!(!draw(&mut app).to_string().contains("lab ⚠"));
    press(&mut app, KeyCode::Char('a'));
    assert!(draw(&mut app).to_string().contains("lab ⚠"));
}

#[test]
fn a_narrow_header() {
    let mut app = failing();
    insta::assert_snapshot!(draw_at(&mut app, 60, NOW));
}

#[test]
fn the_header_gives_way_in_order() {
    let mut app = with_accounts();
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);
    let age = "fetched 12m ago";
    for (width, start) in [
        (80, "╭  Worktrees 5   home 2   lab 4   work 0  mine ─"),
        (66, "╭  Worktrees   home   lab 4   work  mine "),
        (60, "╭  Worktrees   home   lab 4   work  "),
        // The furthest first.
        (52, "╭ …  home   lab 4   work  "),
        (43, "╭ …  home   lab 4  … "),
        (36, "╭ …  lab 4  … "),
        // Nothing more can go.
        (32, "╭  lab 4  "),
        (30, "╭  lab 4  "),
    ] {
        let screen = draw_at(&mut app, width, NOW).to_string();
        let header = screen.lines().next().unwrap().trim_matches('"');
        assert!(header.starts_with(start), "{width}: {header}");
        assert!(header.ends_with(&format!("⚠ {age} ╮")), "{width}: {header}");
    }
}

#[test]
fn the_config_changes_the_key_of_the_previous_view() {
    let mut app = app_with("[keys.dashboard]\nprevious_view = \"b\"\n");
    app.show(with_accounts().snapshot);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(view(&app), "Worktrees");
    press(&mut app, KeyCode::Char('b'));
    assert_eq!(view(&app), "work");
}

/// Moves to the row of this Issue.
fn select_issue(app: &mut App, wanted: &str) {
    for _ in 0..20 {
        press(app, KeyCode::Up);
    }
    while selected_key(app) != wanted {
        press(app, KeyCode::Down);
    }
}

/// What to look up for ENG-1.
fn query() -> NameQuery {
    let projects = ["one", "two", "three"].map(|name| format!("/code/{name}"));
    NameQuery {
        key: "ENG-1".to_owned(),
        title: "Gift cards".to_owned(),
        projects: projects.to_vec(),
    }
}

/// The Issue ENG-1, which three Projects share, in the start dialog.
fn sharing_dialog() -> App {
    let mut app = sharing([vec![], vec![], vec![]]);
    select_issue(&mut app, "ENG-1");
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(effect, Some(Effect::Suggest(query())));
    app
}

/// The names for ENG-1, which still has a branch in the second Project.
fn names() -> NamesFound {
    NamesFound {
        query: query(),
        suggested: Suggested {
            name: "eng-1-gift-cards".to_owned(),
            failure: None,
        },
        projects: vec![
            in_project("one", None, true),
            in_project("two", Some("gifts"), true),
            in_project("three", None, false),
        ],
    }
}

fn in_project(name: &str, linked: Option<&str>, starts: bool) -> InProject {
    InProject {
        path: format!("/code/{name}"),
        linked: linked.map(str::to_owned),
        starts,
    }
}

/// What confirming the dialog of ENG-1 asks for.
fn order(project: &str, branch: &str) -> Effect {
    let sharing = ["one", "two", "three"].map(|name| format!("/code/{name}"));
    Effect::Open(Order {
        opening: Opening::Issue {
            project: format!("/code/{project}"),
            key: "ENG-1".to_owned(),
            branch: branch.to_owned(),
            sharing: sharing.to_vec(),
        },
        hooks: Hooks::Approved,
    })
}

fn open_worktree(project: &str, branch: &str) -> Effect {
    Effect::Open(Order {
        opening: Opening::Worktree(worktree_at(project, branch)),
        hooks: Hooks::Approved,
    })
}

fn worktree_at(project: &str, branch: &str) -> WorktreeAt {
    WorktreeAt {
        destination: Destination {
            project: format!("/code/{project}"),
            branch: branch.to_owned(),
        },
        path: format!("/code/{project}.{branch}"),
    }
}

#[test]
fn enter_opens_the_worktree_of_a_row() {
    let mut app = busy();
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(effect, Some(open_worktree("api", "ops-7-limits")));
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("⠋ Opening ops-7-limits"), "{screen}");

    // One at a time, and quitting would leave it half done.
    for key in [KeyCode::Enter, KeyCode::Char('s'), KeyCode::Char('q')] {
        let said = message(&mut app, key);
        assert!(
            said.starts_with("Still busy: Opening ops-7-limits"),
            "{said}"
        );
    }
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.press(&ctrl_c, NOW), Some(Effect::Quit));
    app.opened(Outcome::Over(vec![Said::fine("Opened ops-7-limits")]), NOW);
    assert_eq!(said(&app, NOW), Some("Opened ops-7-limits"));
    assert_eq!(press(&mut app, KeyCode::Char('q')), Some(Effect::Quit));
}

#[test]
fn enter_on_a_shared_issue_goes_to_the_worktree_its_row_shows() {
    let mut app = sharing([vec![], vec![refunds("two", false)], vec![]]);
    select_issue(&mut app, "ENG-2");
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(effect, Some(open_worktree("two", "eng-2-refunds")));
}

#[test]
fn a_project_shares_an_issue_before_its_list_is_fetched() {
    let mut found = refunds("two", false);
    found.issue.as_mut().unwrap().details = None;
    let mut app = sharing([vec![], vec![found], vec![]]);
    let unfetched = &mut app.snapshot.projects[1];
    unfetched.issues.clear();
    unfetched.every_issue.clear();
    select_issue(&mut app, "ENG-2");
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(effect, Some(open_worktree("two", "eng-2-refunds")));
    app.opened(Outcome::Over(Vec::new()), NOW);

    // The dialog offers it too, and its Worktrees are checked.
    select_issue(&mut app, "ENG-1");
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(effect, Some(Effect::Suggest(query())));
    app.names_found(names());
    press(&mut app, KeyCode::Down);
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(effect, Some(order("one", "eng-1-gift-cards")));
}

#[test]
fn an_issue_of_one_project_only_needs_a_branch() {
    let mut app = busy_issues();
    select_issue(&mut app, "ENG-41");
    let Some(Effect::Suggest(query)) = press(&mut app, KeyCode::Enter) else {
        panic!("it asks for a name");
    };
    assert!(draw(&mut app).to_string().contains("looking up a name"));
    press(&mut app, KeyCode::Enter);
    let screen = draw(&mut app).to_string();
    assert!(
        screen.contains("The name for the branch isn't there yet"),
        "{screen}"
    );

    app.names_found(NamesFound {
        query,
        suggested: Suggested {
            name: "eng-41-gift-cards".to_owned(),
            failure: None,
        },
        projects: vec![in_project("shop", None, true)],
    });
    insta::assert_snapshot!(draw(&mut app));
    let effect = press(&mut app, KeyCode::Enter);
    let Some(Effect::Open(Order { opening, .. })) = effect else {
        panic!("{effect:?}");
    };
    assert_eq!(
        (opening.project(), opening.branch()),
        ("/code/shop", "eng-41-gift-cards")
    );
}

#[test]
fn a_shared_issue_needs_a_project_before_it_can_be_confirmed() {
    let mut app = sharing_dialog();
    app.names_found(names());
    insta::assert_snapshot!(draw(&mut app));
    for _ in 0..2 {
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        let screen = draw(&mut app).to_string();
        assert!(screen.contains("Choose the Project first"), "{screen}");
    }
    press(&mut app, KeyCode::Down);
    assert!(draw(&mut app).to_string().contains("eng-1-gift-cards"));
    // A branch still linked to the Issue comes first.
    press(&mut app, KeyCode::Char('j'));
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("branch   gifts"), "{screen}");
    assert!(screen.contains("It also Starts the Issue"), "{screen}");
    press(&mut app, KeyCode::Down);
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("start_on_open is off"), "{screen}");
    press(&mut app, KeyCode::Up);
    assert_eq!(press(&mut app, KeyCode::Enter), Some(order("two", "gifts")));
}

#[test]
fn names_for_the_same_key_of_another_tracker_are_left_out() {
    let mut app = sharing_dialog();
    let mut others = names();
    others.query.projects = vec!["/code/api".to_owned()];
    app.names_found(others);
    assert!(draw(&mut app).to_string().contains("looking up a name"));
    app.names_found(names());
    assert!(draw(&mut app).to_string().contains("eng-1-gift-cards"));
}

#[test]
fn the_users_own_branch_stays() {
    let mut app = sharing_dialog();
    press(&mut app, KeyCode::Tab);
    // These are keys of the dashboard and of the dialog too.
    type_text(&mut app, "qjk");
    app.names_found(names());
    for key in [
        KeyCode::Backspace,
        KeyCode::Home,
        KeyCode::Delete,
        KeyCode::End,
    ] {
        press(&mut app, key);
    }
    app.paste("-é\n");
    for key in [
        KeyCode::Left,
        KeyCode::Char('x'),
        KeyCode::Right,
        KeyCode::Char('y'),
    ] {
        press(&mut app, key);
    }
    press(&mut app, KeyCode::Down);
    assert_eq!(press(&mut app, KeyCode::Enter), Some(order("one", "j-xéy")));
}

#[test]
fn a_branch_needs_a_name() {
    let mut app = sharing_dialog();
    app.names_found(names());
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Tab);
    app.press(
        &KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        NOW,
    );
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("The branch needs a name"), "{screen}");
}

#[test]
fn what_is_refused_comes_back_and_esc_leaves_it() {
    let mut app = sharing_dialog();
    app.names_found(names());
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert!(!draw(&mut app).to_string().contains("branch   "));
    app.opened(Outcome::Refused("a..b isn't a branch name".to_owned()), NOW);
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("a..b isn't a branch name"), "{screen}");
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(order("one", "eng-1-gift-cards"))
    );
    app.opened(Outcome::Refused("no".to_owned()), NOW);
    press(&mut app, KeyCode::Esc);
    // The keys are the dashboard's again.
    assert_eq!(press(&mut app, KeyCode::Char('q')), Some(Effect::Quit));
}

#[test]
fn the_user_decides_about_hooks_nobody_approved() {
    let mut app = busy();
    let Some(Effect::Open(order)) = press(&mut app, KeyCode::Enter) else {
        panic!("it opens the Worktree");
    };
    let hook = r#"{"type": "pre-start", "name": "deps", "template": "npm install"}"#;
    let hook: Hook = serde_json::from_str(hook).unwrap();
    let hooks = || Outcome::HooksNeeded {
        order: order.clone(),
        hooks: vec![hook.clone()],
    };
    app.opened(hooks(), NOW);
    insta::assert_snapshot!(draw(&mut app));
    press(&mut app, KeyCode::Esc);
    assert_eq!(press(&mut app, KeyCode::Char('r')), Some(Effect::Refresh));

    for (moves, answer) in [(1, Hooks::All), (2, Hooks::Skip)] {
        app.opened(hooks(), NOW);
        // A stray key runs nothing.
        assert_eq!(press(&mut app, KeyCode::Enter), None);
        for _ in 0..moves {
            press(&mut app, KeyCode::Down);
        }
        let expected = Order {
            hooks: answer,
            ..order.clone()
        };
        assert_eq!(
            press(&mut app, KeyCode::Enter),
            Some(Effect::Open(expected))
        );
    }
}

#[test]
fn a_question_waits_until_the_user_leaves_the_search() {
    let mut app = sharing_dialog();
    app.names_found(names());
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    type_text(&mut app, "/gi");
    app.opened(Outcome::Refused("no such branch".to_owned()), NOW);
    let screen = draw(&mut app).to_string();
    assert!(!screen.contains("no such branch"), "{screen}");
    assert!(screen.contains("There is a question"), "{screen}");
    type_text(&mut app, "ft");
    assert_eq!(app.query.text(), "gift");
    // This key is still for the search.
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("no such branch"), "{screen}");
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(effect, Some(order("one", "eng-1-gift-cards")));
}

#[test]
fn the_user_chooses_a_session() {
    let worktree = worktree_at("shop", "eng-41-gift-cards");
    let living = |id: &str| ChosenSession::Living(id.to_owned());
    let session = |session, label: &str, used_by: &[&str]| SessionChoice {
        session,
        label: label.to_owned(),
        used_by: used_by.iter().map(|name| (*name).to_owned()).collect(),
    };
    let needed = || Outcome::SessionNeeded {
        said: vec![
            Said::fine("Created Worktree eng-41-gift-cards"),
            Said::problem("can't move ENG-41 forward: Linear can't be reached"),
        ],
        worktree: worktree.clone(),
        project: "shop".to_owned(),
        sessions: vec![
            session(living("session:a"), "work", &[]),
            session(ChosenSession::New, "New session", &[]),
            session(living("session:b"), "backend", &["api"]),
        ],
    };
    let mut app = busy();
    app.opened(needed(), NOW);
    insta::assert_snapshot!(draw(&mut app));
    press(&mut app, KeyCode::Down);
    let effect = press(&mut app, KeyCode::Enter);
    assert_eq!(
        effect,
        Some(Effect::HandOff(worktree.clone(), ChosenSession::New))
    );
    // What was said before the question isn't lost, and problems come first.
    let texts = |app: &App| -> Vec<String> {
        let said = app.messages(NOW).iter();
        said.map(|said| said.text.clone()).collect()
    };
    let failure = "can't move ENG-41 forward: Linear can't be reached";
    let created = "Created Worktree eng-41-gift-cards";
    app.opened(
        Outcome::Over(vec![Said::fine("Opened eng-41-gift-cards")]),
        NOW,
    );
    let opened = "Opened eng-41-gift-cards";
    assert_eq!(texts(&app), [failure, created, opened]);

    app.opened(needed(), NOW);
    press(&mut app, KeyCode::Esc);
    let no_tab = "eng-41-gift-cards got no Tab, and its Worktree stays";
    assert_eq!(texts(&app), [failure, created, no_tab]);
}

#[test]
fn s_starts_the_issue_of_a_row() {
    let to_start = |project: &str, key: &str, branch: Option<&str>| {
        Some(Effect::Start(ToStart {
            projects: vec![format!("/code/{project}")],
            key: key.to_owned(),
            branch: branch.map(str::to_owned),
        }))
    };
    let mut app = busy();
    let effect = press(&mut app, KeyCode::Char('s'));
    assert_eq!(effect, to_start("api", "OPS-7", Some("ops-7-limits")));
    let said = [
        Said::fine("Moved OPS-7 to Doing"),
        Said::problem("can't assign OPS-7 to you: no"),
    ];
    app.done(said.to_vec(), NOW);
    let screen = draw(&mut app);
    assert_eq!(cell_of(&screen, "▸ Moved OPS-7 to Doing").fg, Color::Cyan);
    assert_eq!(cell_of(&screen, "▸ can't assign").fg, Color::Red);

    press(&mut app, KeyCode::Down);
    let said = message(&mut app, KeyCode::Char('s'));
    assert_eq!(said, "This Worktree has no Issue");
    press(&mut app, KeyCode::Down);
    let said = message(&mut app, KeyCode::Char('s'));
    assert!(said.starts_with("ENG-12 is only a guess"), "{said}");

    // Its row is the Issue itself, so there is nothing to guess.
    let mut app = busy_issues();
    select_issue(&mut app, "ENG-12");
    let effect = press(&mut app, KeyCode::Char('s'));
    assert_eq!(effect, to_start("shop", "ENG-12", None));

    // Nobody knows yet which of the Projects it is for.
    let mut app = sharing([vec![], vec![], vec![]]);
    select_issue(&mut app, "ENG-1");
    let effect = press(&mut app, KeyCode::Char('s'));
    let to_start = ToStart {
        projects: query().projects,
        key: "ENG-1".to_owned(),
        branch: None,
    };
    assert_eq!(effect, Some(Effect::Start(to_start)));
}

#[test]
fn a_newer_state_blocks_opening_but_not_the_rest() {
    let updated = "moira was updated, restart it";
    let mut app = busy();
    app.snapshot.is_outdated = true;
    app.snapshot.problems = (1..=5).map(|number| format!("problem {number}")).collect();
    let screen = draw(&mut app).to_string();
    assert!(screen.contains(updated), "{screen}");
    assert_eq!(message(&mut app, KeyCode::Enter), updated);
    assert!(app.flow.work.is_none());
    let effect = press(&mut app, KeyCode::Char('s'));
    assert!(matches!(effect, Some(Effect::Start(_))));

    // Also if it was updated while the dialog was open.
    let mut app = sharing_dialog();
    app.names_found(names());
    press(&mut app, KeyCode::Down);
    app.snapshot.is_outdated = true;
    assert_eq!(message(&mut app, KeyCode::Enter), updated);
}

#[test]
fn the_config_changes_the_keys_of_the_dialogs() {
    let config = "[keys.new_worktree]\nconfirm = \"ctrl-s\"\ncancel = \"ctrl-g\"";
    let mut app = make_busy(app_with(config));
    press(&mut app, KeyCode::Tab);
    select_issue(&mut app, "ENG-41");
    press(&mut app, KeyCode::Enter);
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("ctrl-s  create"), "{screen}");
    type_text(&mut app, "gifts");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    let confirm = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(matches!(app.press(&confirm, NOW), Some(Effect::Open(_))));
}

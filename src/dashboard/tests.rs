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
use crate::dashboard::app::{App, Effect, OpenTabs, Snapshot};
use crate::dashboard::draw;
use crate::dashboard::fixtures::{self, issue, last, project, worktree};
use crate::error::{Error, Kind};
use crate::forge::{Counts, Mergeability, PrState, PullRequest, Reviews};
use crate::list::{PrLookup, Row, Worktree};
use crate::wt::Unmanaged;

const SECOND: Time = 1000;
const MINUTE: Time = 60 * SECOND;
/// The clock of every screen.
const NOW: Time = 100_000 * MINUTE;

fn app() -> App {
    let config = Config::parse("").unwrap();
    App::new(&config, Layout::Table, Some("/code".to_owned()), NOW)
}

/// Two Projects with a bit of everything.
fn busy() -> App {
    let mut app = app();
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
    row.forge = Some(last(NOW - 30 * SECOND));
    row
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
    row
}

fn draw_at(app: &mut App, width: u16, now: Time) -> TestBackend {
    let mut terminal = Terminal::new(TestBackend::new(width, 16)).unwrap();
    terminal.draw(|frame| draw::draw(frame, app, now)).unwrap();
    terminal.backend().clone()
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
        .flat_map(|group| group.worktrees)
        .map(|shown| shown.worktree.branch.as_str())
        .collect()
}

fn selected(app: &App) -> &str {
    let mut projects = app.snapshot.projects.iter();
    projects
        .find_map(|project| project.worktrees.iter().find(|row| app.is_selected(row)))
        .map_or("", |worktree| &worktree.branch)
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
    // In the title of the Issue, before the Tabs.
    let found = cell_of(&screen, "login  ▣");
    assert!(found.modifier.contains(Modifier::UNDERLINED));
    let other = cell_of(&screen, "the login  ▣");
    assert!(!other.modifier.contains(Modifier::UNDERLINED));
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
        (vec![("window:1", false), ("window:2", false)], "–"),
    ] {
        let known = known.into_iter();
        app.tabs = OpenTabs::Known(known.map(|(id, open)| (id.to_owned(), open)).collect());
        let screen = draw(&mut app).to_string();
        let row = screen.lines().find(|line| line.contains("ENG-12")).unwrap();
        let (_, after) = row.split_once("Fix the login").unwrap();
        assert!(after.trim_start().starts_with(tabs), "{screen}");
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
        problems: Vec::new(),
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
    assert!(screen.contains("#51 open ⚠ 3h"), "{screen}");
    assert!(screen.contains("⚠ unknown"), "{screen}");
    assert!(screen.contains("Empty the cart"), "{screen}");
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
    for (age, text, color) in [
        (119 * SECOND, "1m", Color::DarkGray),
        (2 * MINUTE, "2m", Color::Yellow),
        (10 * MINUTE - 1, "9m", Color::Yellow),
        (10 * MINUTE, "⚠ 10m", Color::Red),
        (3 * 60 * MINUTE, "⚠ 3h", Color::Red),
    ] {
        let mut app = app();
        app.show(Snapshot {
            projects: vec![fixtures::project_with_pr(fixtures::pr(), NOW - age)],
            ..Snapshot::default()
        });
        // The one of the row, not of the header.
        let screen = draw(&mut app);
        assert_eq!(cell_of(&screen, &format!("{text}  ")).fg, color, "{text}");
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
    for (key, message) in [
        (KeyCode::Char('v'), "The detail layout isn't built yet"),
        (KeyCode::Tab, "The Issues view isn't built yet"),
    ] {
        assert_eq!(press(&mut app, key), None);
        assert_eq!(app.message(NOW + 5 * SECOND - 1), Some(message));
        assert_eq!(app.message(NOW + 5 * SECOND), None);
    }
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
    assert!(screen.contains("▌branch-30"), "{screen}");
    assert!(!screen.contains("branch-10"), "{screen}");
    for _ in 0..20 {
        press(&mut app, KeyCode::Up);
    }
    let screen = draw(&mut app).to_string();
    assert!(screen.contains("▌branch-10"), "{screen}");
    // With the title of its group.
    assert!(screen.contains("30 worktrees"), "{screen}");
}

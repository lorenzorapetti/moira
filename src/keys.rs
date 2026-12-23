//! The keys of moira's screens: `[keys.<screen>]` and `[keys.common]`.

use std::collections::BTreeMap;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;

use crate::config::{Place, Problem};

/// What a key does. The config has its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Quit,
    Up,
    Down,
    NextGroup,
    PreviousGroup,
    First,
    Last,
    Open,
    OpenPr,
    OpenIssue,
    Start,
    Select,
    SelectCandidates,
    Cleanup,
    Search,
    SwitchView,
    PreviousView,
    SwitchLayout,
    SwitchGrouping,
    ToggleEveryIssue,
    FilterIssues,
    ToggleCurrentCycle,
    Refresh,
    Confirm,
    Cancel,
    NextField,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::Up => "up",
            Self::Down => "down",
            Self::NextGroup => "next_group",
            Self::PreviousGroup => "previous_group",
            Self::First => "first",
            Self::Last => "last",
            Self::Open => "open",
            Self::OpenPr => "open_pr",
            Self::OpenIssue => "open_issue",
            Self::Start => "start",
            Self::Select => "select",
            Self::SelectCandidates => "select_candidates",
            Self::Cleanup => "cleanup",
            Self::Search => "search",
            Self::SwitchView => "switch_view",
            Self::PreviousView => "previous_view",
            Self::SwitchLayout => "switch_layout",
            Self::SwitchGrouping => "switch_grouping",
            Self::ToggleEveryIssue => "toggle_every_issue",
            Self::FilterIssues => "filter_issues",
            Self::ToggleCurrentCycle => "toggle_current_cycle",
            Self::Refresh => "refresh",
            Self::Confirm => "confirm",
            Self::Cancel => "cancel",
            Self::NextField => "next_field",
        }
    }
}

/// The actions of a screen, each with its built-in keys.
type Actions = &'static [(Action, &'static [&'static str])];

/// The actions every screen has.
const COMMON: &str = "common";
pub const DASHBOARD: &str = "dashboard";
/// The dialogs of the dashboard, of which the first makes a Worktree.
pub const DIALOGS: &str = "new_worktree";

const SCREENS: [(&str, Actions); 4] = [
    (
        COMMON,
        &[
            (Action::Quit, &["q"]),
            (Action::Up, &["up", "k"]),
            (Action::Down, &["down", "j"]),
        ],
    ),
    (
        DASHBOARD,
        &[
            (Action::NextGroup, &["]"]),
            (Action::PreviousGroup, &["["]),
            (Action::First, &["home"]),
            (Action::Last, &["end"]),
            (Action::Open, &["enter"]),
            (Action::OpenPr, &["o"]),
            (Action::OpenIssue, &["O"]),
            (Action::Start, &["s"]),
            (Action::Select, &["space"]),
            (Action::SelectCandidates, &["x"]),
            (Action::Cleanup, &["c"]),
            (Action::Search, &["/"]),
            (Action::SwitchView, &["tab"]),
            (Action::PreviousView, &["shift-tab"]),
            (Action::SwitchLayout, &["v"]),
            (Action::SwitchGrouping, &["g"]),
            (Action::ToggleEveryIssue, &["a"]),
            (Action::FilterIssues, &["f"]),
            (Action::ToggleCurrentCycle, &["C"]),
            (Action::Refresh, &["r"]),
        ],
    ),
    (
        "cleanup",
        &[
            (Action::Confirm, &["enter", "y"]),
            (Action::Cancel, &["esc", "n"]),
        ],
    ),
    (
        DIALOGS,
        &[
            (Action::Confirm, &["enter"]),
            (Action::Cancel, &["esc"]),
            (Action::NextField, &["tab"]),
        ],
    ),
];

const NAMED_KEYS: [&str; 27] = [
    "enter",
    "esc",
    "space",
    "tab",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// The user's own keys, by screen and action.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Keys(BTreeMap<String, BTreeMap<String, Key>>);

/// A key such as `s`, `S`, `enter` or `ctrl-r`, in one spelling only.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct Key(String);

impl Keys {
    /// Refuses unknown screens and actions.
    pub fn validate_names(&self) -> Result<(), Problem> {
        for (screen, keys) in &self.0 {
            if !SCREENS.iter().any(|(name, _)| name == screen) {
                let screens = SCREENS.map(|(name, _)| name).join(", ");
                let problem = Problem::new(format!("unknown screen, use one of {screens}"));
                return Err(problem.in_table(&["keys", screen]));
            }
            let actions: Vec<_> = actions(screen).map(|(action, _)| action.name()).collect();
            if let Some(unknown) = keys.keys().find(|key| !actions.contains(&key.as_str())) {
                let actions = actions.join(", ");
                let problem = format!("unknown action {unknown}, use one of {actions}");
                return Err(Problem::of_keys(&[unknown], problem).in_table(&["keys", screen]));
            }
        }
        Ok(())
    }

    /// Refuses a key with two actions on a screen.
    pub fn validate_uses(&self) -> Result<(), Problem> {
        for (screen, _) in SCREENS {
            let mut seen: Vec<(Key, Action)> = Vec::new();
            for (action, keys) in self.on(screen) {
                for key in keys {
                    if let Some((_, other)) = seen.iter().find(|(other, _)| *other == key) {
                        let problem = format!(
                            "[keys.{screen}]: {:?} is the key of both {} and {}",
                            key.0,
                            other.name(),
                            action.name()
                        );
                        let places = [*other, action].map(|action| self.place(screen, action));
                        return Err(Problem::at(places, problem));
                    }
                    seen.push((key, action));
                }
            }
        }
        Ok(())
    }

    /// Where the user chose the key of an action on a screen, if they did.
    fn place(&self, screen: &str, action: Action) -> Place {
        let own = self.0.get(screen);
        let is_own = own.is_some_and(|own| own.contains_key(action.name()));
        let table = if is_own { screen } else { COMMON };
        ["keys", table, action.name()].map(str::to_owned).to_vec()
    }

    /// What the key someone pressed does on a screen, if anything.
    pub fn pressed(&self, screen: &str, event: &KeyEvent) -> Option<Action> {
        let key = Key::pressed(event)?;
        let (action, _) = self.on(screen).find(|(_, keys)| keys.contains(&key))?;
        Some(action)
    }

    /// The keys of each action on a screen: the screen's own, else the common
    /// ones, else the built-in ones. A key the screen gives to an action of its
    /// own is taken from the common actions there.
    pub fn on(&self, screen: &str) -> impl Iterator<Item = (Action, Vec<Key>)> {
        let own = self.0.get(screen);
        let common = self.0.get(COMMON);
        actions(screen).map(move |(action, built_in)| {
            if let Some(key) = own.and_then(|own| own.get(action.name())) {
                return (action, vec![key.clone()]);
            }
            let mut keys = match common.and_then(|common| common.get(action.name())) {
                Some(key) => vec![key.clone()],
                None => built_in.iter().map(|key| Key((*key).to_owned())).collect(),
            };
            if self::actions(COMMON).any(|(name, _)| name == action) {
                keys.retain(|key| !own.is_some_and(|own| own.values().any(|own| own == key)));
            }
            (action, keys)
        })
    }
}

/// The actions of a screen, the common ones first.
fn actions(screen: &str) -> impl Iterator<Item = (Action, &'static [&'static str])> {
    SCREENS
        .into_iter()
        .filter(move |(name, _)| *name == COMMON || *name == screen)
        .flat_map(|(_, actions)| actions.iter().copied())
}

impl Key {
    /// The key someone pressed. None for one that can't be in the config.
    pub fn pressed(event: &KeyEvent) -> Option<Self> {
        let mut modifiers = event.modifiers;
        let name = match event.code {
            KeyCode::Char(' ') => "space".to_owned(),
            KeyCode::Char(character) => {
                // The character says it already.
                modifiers.remove(KeyModifiers::SHIFT);
                character.to_string()
            }
            KeyCode::BackTab => {
                modifiers.insert(KeyModifiers::SHIFT);
                "tab".to_owned()
            }
            KeyCode::Enter => "enter".to_owned(),
            KeyCode::Esc => "esc".to_owned(),
            KeyCode::Tab => "tab".to_owned(),
            KeyCode::Backspace => "backspace".to_owned(),
            KeyCode::Delete => "delete".to_owned(),
            KeyCode::Insert => "insert".to_owned(),
            KeyCode::Home => "home".to_owned(),
            KeyCode::End => "end".to_owned(),
            KeyCode::PageUp => "pageup".to_owned(),
            KeyCode::PageDown => "pagedown".to_owned(),
            KeyCode::Up => "up".to_owned(),
            KeyCode::Down => "down".to_owned(),
            KeyCode::Left => "left".to_owned(),
            KeyCode::Right => "right".to_owned(),
            KeyCode::F(number) => format!("f{number}"),
            _ => return None,
        };
        let prefixes = [
            (KeyModifiers::CONTROL, "ctrl-"),
            (KeyModifiers::ALT, "alt-"),
            (KeyModifiers::SHIFT, "shift-"),
        ];
        let prefixes = prefixes
            .into_iter()
            .filter(|(modifier, _)| modifiers.contains(*modifier))
            .map(|(_, prefix)| prefix);
        let text: String = prefixes.chain([name.as_str()]).collect();
        Self::try_from(text).ok()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Key {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let unknown = || {
            format!(
                "{text:?} isn't a key: use a character or one of {}, after any of ctrl-, alt- \
                 and shift-",
                NAMED_KEYS.join(", ")
            )
        };
        let mut rest = text.as_str();
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        loop {
            let (modifier, after) = if let Some(after) = rest.strip_prefix("ctrl-") {
                (&mut ctrl, after)
            } else if let Some(after) = rest.strip_prefix("alt-") {
                (&mut alt, after)
            } else if let Some(after) = rest.strip_prefix("shift-") {
                (&mut shift, after)
            } else {
                break;
            };
            *modifier = true;
            rest = after;
        }

        let mut characters = rest.chars();
        let key = match (characters.next(), characters.next()) {
            (Some(character), None) if !character.is_whitespace() && !character.is_control() => {
                // Terminals send a shifted character as another character, and
                // the same code for ctrl with either case.
                if shift && !character.is_ascii_alphabetic() {
                    return Err(unknown());
                }
                let upper = std::mem::take(&mut shift);
                if ctrl {
                    character.to_ascii_lowercase().to_string()
                } else if upper {
                    character.to_ascii_uppercase().to_string()
                } else {
                    character.to_string()
                }
            }
            _ if NAMED_KEYS.contains(&rest) => rest.to_owned(),
            _ => return Err(unknown()),
        };
        let modifiers = [(ctrl, "ctrl-"), (alt, "alt-"), (shift, "shift-")];
        let modifiers = modifiers.into_iter().filter(|(on, _)| *on);
        Ok(Self(
            modifiers
                .map(|(_, name)| name)
                .chain([key.as_str()])
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_keys_are_valid() {
        Keys::default().validate_uses().unwrap();
        for (_, actions) in SCREENS {
            for key in actions.iter().flat_map(|(_, keys)| *keys) {
                assert_eq!(Key::try_from((*key).to_owned()).unwrap().0, *key);
            }
        }
    }

    #[test]
    fn a_key_has_one_spelling() {
        for (text, key) in [
            ("s", "s"),
            ("S", "S"),
            ("shift-s", "S"),
            ("-", "-"),
            ("ctrl--", "ctrl--"),
            ("alt-ctrl-R", "ctrl-alt-r"),
            ("shift-tab", "shift-tab"),
        ] {
            assert_eq!(Key::try_from(text.to_owned()).unwrap().0, key);
        }
        for text in ["", " ", "ctrl-", "shift-1", "Enter", "qq", "\n"] {
            Key::try_from(text.to_owned()).unwrap_err();
        }
    }

    #[test]
    fn a_pressed_key_is_spelled_as_in_the_config() {
        for (code, modifiers, key) in [
            (KeyCode::Char('s'), KeyModifiers::NONE, "s"),
            (KeyCode::Char('S'), KeyModifiers::SHIFT, "S"),
            (KeyCode::Char('?'), KeyModifiers::SHIFT, "?"),
            (KeyCode::Char(' '), KeyModifiers::NONE, "space"),
            (KeyCode::Char('r'), KeyModifiers::CONTROL, "ctrl-r"),
            (
                KeyCode::Enter,
                KeyModifiers::ALT | KeyModifiers::CONTROL,
                "ctrl-alt-enter",
            ),
            (KeyCode::BackTab, KeyModifiers::SHIFT, "shift-tab"),
            (KeyCode::F(5), KeyModifiers::NONE, "f5"),
        ] {
            let pressed = Key::pressed(&KeyEvent::new(code, modifiers));
            assert_eq!(pressed, Some(Key(key.to_owned())));
        }
        let unknown = KeyEvent::new(KeyCode::CapsLock, KeyModifiers::NONE);
        assert_eq!(Key::pressed(&unknown), None);
    }

    #[test]
    fn a_screen_can_use_a_common_key_for_its_own_action() {
        for toml in [
            "dashboard = { start = \"q\" }",
            "common = { quit = \"z\" }\ndashboard = { start = \"z\" }",
        ] {
            let keys: Keys = toml::from_str(toml).unwrap();
            keys.validate_uses().unwrap();
            let quit = |screen| {
                let mut actions = keys.on(screen);
                let (_, keys) = actions.find(|(action, _)| *action == Action::Quit).unwrap();
                keys.len()
            };
            assert_eq!((quit("dashboard"), quit("cleanup")), (0, 1));
        }

        // Not when the screen gives both actions the key.
        let toml = "dashboard = { start = \"q\", quit = \"q\" }";
        let keys: Keys = toml::from_str(toml).unwrap();
        keys.validate_uses().unwrap_err();
    }

    #[test]
    fn a_screens_own_key_wins_over_the_common_one() {
        let keys: Keys =
            toml::from_str("common = { quit = \"Q\" }\ndashboard = { quit = \"ctrl-c\" }").unwrap();
        keys.validate_uses().unwrap();

        let quit = |screen| {
            let (_, keys) = keys
                .on(screen)
                .find(|(action, _)| *action == Action::Quit)
                .unwrap();
            keys
        };
        assert_eq!(quit("dashboard"), [Key("ctrl-c".to_owned())]);
        assert_eq!(quit("cleanup"), [Key("Q".to_owned())]);
    }
}

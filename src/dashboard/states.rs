//! The Issues of a Tracker account by their Tracker states.

use crate::config::StateKind;
use crate::dashboard::shown::Shown;
use crate::list::Details;
use crate::tracker::Position;

/// A Tracker state, or several of teams, projects or repositories of one account that
/// are the same to the user.
pub struct SharedState<'a> {
    /// As the Tracker spells it for the first Issue.
    pub name: &'a str,
    /// That of the State category it maps to.
    pub kind: StateKind,
    /// The lowest of all, if any is known.
    position: Option<Position>,
}

impl<'a> SharedState<'a> {
    fn of(details: &'a Details) -> Self {
        Self {
            name: &details.state,
            kind: details.kind,
            position: details.position,
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        self.kind == other.kind && self.name.to_lowercase() == other.name.to_lowercase()
    }

    fn add(&mut self, other: &Self) {
        let positions = [self.position, other.position].into_iter();
        self.position = positions.flatten().min();
    }

    /// What to sort by. Without a position it is the last of its kind.
    fn place(&self) -> impl Ord + use<> {
        let is_unknown = self.position.is_none();
        (
            self.kind,
            is_unknown,
            self.position,
            self.name.to_lowercase(),
        )
    }
}

/// These rows by state, in the order of the Tracker. A row without an Issue is in none.
pub fn by_state<'a>(
    rows: impl IntoIterator<Item = Shown<'a>>,
) -> Vec<(SharedState<'a>, Vec<Shown<'a>>)> {
    let mut groups: Vec<(SharedState, Vec<Shown>)> = Vec::new();
    for shown in rows {
        let Some(state) = shown.item.details().map(SharedState::of) else {
            continue;
        };
        match groups.iter_mut().find(|(known, _)| known.is_same(&state)) {
            Some((known, rows)) => {
                known.add(&state);
                rows.push(shown);
            }
            None => groups.push((state, vec![shown])),
        }
    }
    groups.sort_by_cached_key(|(state, _)| state.place());
    groups
}

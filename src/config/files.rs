//! The files of one config: `config.toml` and the ones it includes.

use std::borrow::Cow;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use super::{Config, Text};
use crate::error::{Error, Kind};
use crate::xdg;

/// The key that only one file can have, because its order has a meaning.
const STATE_CATEGORY: &str = "state_category";

/// The files of one config, in their order: a later one wins over those before it.
pub struct Files {
    main: PathBuf,
    present: Vec<ConfigFile>,
    /// The included ones that don't exist.
    missing: Vec<PathBuf>,
}

struct ConfigFile {
    path: PathBuf,
    table: Table,
}

/// The keys that lead to something in a config.
pub type Place = Vec<String>;

/// Something wrong in a config, and the places it is at.
#[derive(Debug)]
pub struct Problem {
    message: String,
    places: Vec<Place>,
}

impl Problem {
    /// A problem of a whole table.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            places: vec![Vec::new()],
        }
    }

    /// A problem of each of these keys in a table.
    pub fn of_keys(keys: &[&str], message: impl Into<String>) -> Self {
        let places = keys.iter().map(|key| vec![(*key).to_owned()]);
        Self::at(places, message)
    }

    pub fn at(places: impl IntoIterator<Item = Place>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            places: places.into_iter().collect(),
        }
    }

    /// The same, seen from the table that these keys lead down from.
    pub fn below(mut self, keys: &[&str]) -> Self {
        for place in &mut self.places {
            place.splice(0..0, keys.iter().map(|key| (*key).to_owned()));
        }
        self
    }

    /// The same, seen from outside this table, which the message then starts with.
    pub fn in_table(self, keys: &[&str]) -> Self {
        let name: Vec<_> = keys.iter().map(|key| spelled(key)).collect();
        self.below(keys).titled(&format!("[{}]", name.join(".")))
    }

    /// The same with this before the message.
    pub fn titled(mut self, title: &str) -> Self {
        self.message = format!("{title}: {}", self.message);
        self
    }
}

impl Files {
    /// Takes the main file with this content, and reads the ones it includes.
    pub fn read(main: &Path, content: &str) -> Result<Self, Error> {
        let (file, include) = ConfigFile::parse(main.to_owned(), content)?;
        let mut files = Self {
            main: main.to_owned(),
            present: vec![file],
            missing: Vec::new(),
        };
        for included in include {
            let path = files.locate(included.as_str())?;
            let Some(content) = read_if_there(&path)? else {
                files.missing.push(path);
                continue;
            };
            let (file, _) = ConfigFile::parse(path, &content)?;
            if file.table.contains_key("include") {
                let problem = "include: only the main config can include files";
                return Err(malformed(&[&file.path], problem));
            }
            files.present.push(file);
        }
        let listing = files.having(&[STATE_CATEGORY]);
        if listing.len() > 1 {
            let problem = "[[state_category]]: only one file can have them, because their order \
                           has a meaning";
            return Err(malformed(&listing, problem));
        }
        Ok(files)
    }

    /// The path that `include` means with this. A relative one is from the folder
    /// of the main file as it was opened, which can be a link.
    fn locate(&self, included: &str) -> Result<PathBuf, Error> {
        let Some(rest) = included.strip_prefix("~/") else {
            let folder = self.main.parent().unwrap_or(Path::new(""));
            return Ok(folder.join(included));
        };
        let home = xdg::home().ok_or_else(|| {
            let problem = "include: there is no home folder for ~/, because HOME isn't set";
            malformed(&[&self.main], problem)
        })?;
        Ok(home.join(rest))
    }

    /// All files as one.
    pub fn merged(&self) -> Table {
        let mut merged = Table::new();
        for file in &self.present {
            merge(&mut merged, &file.table, &[]);
        }
        merged
    }

    pub fn list_state_categories(&self) -> bool {
        !self.having(&[STATE_CATEGORY]).is_empty()
    }

    /// What to warn about for each included file that doesn't exist.
    pub fn missing(&self) -> Vec<String> {
        let main = self.main.display();
        let missing = self.missing.iter();
        missing
            .map(|path| format!("{main}: include: {} doesn't exist", path.display()))
            .collect()
    }

    /// The error for a problem, which names the files it is in.
    pub fn error(&self, problem: &Problem) -> Error {
        malformed(&self.at(&problem.places), &problem.message)
    }

    /// The same as a text to warn with.
    pub fn warning(&self, problem: &Problem) -> String {
        self.error(problem).message
    }

    /// The files that these places are in, or else the main one.
    fn at(&self, places: &[Place]) -> Vec<&Path> {
        let found: Vec<_> = places
            .iter()
            .flat_map(|place| {
                let keys: Vec<_> = place.iter().map(String::as_str).collect();
                self.having(&keys)
            })
            .collect();
        let files = self.present.iter().map(|file| file.path.as_path());
        let files: Vec<_> = files.filter(|path| found.contains(path)).collect();
        if files.is_empty() {
            vec![&self.main]
        } else {
            files
        }
    }

    /// The files that have something at this place, which is all of them without keys.
    /// Of a value, that is only the one that counts, except that no `state_category`
    /// wins over another.
    fn having(&self, place: &[&str]) -> Vec<&Path> {
        if place.is_empty() {
            return self
                .present
                .iter()
                .map(|file| file.path.as_path())
                .collect();
        }
        let mut found: Vec<&Path> = Vec::new();
        for file in &self.present {
            let Some(value) = file.get(place) else {
                continue;
            };
            if !value.is_table() && place != [STATE_CATEGORY] {
                found.clear();
            }
            found.push(&file.path);
        }
        found
    }
}

impl ConfigFile {
    /// Checks one file as far as it can be on its own, and also returns what it
    /// includes.
    fn parse(path: PathBuf, content: &str) -> Result<(Self, Vec<Text>), Error> {
        let read = || Ok((toml::from_str(content)?, toml::from_str(content)?));
        let (config, table): (Config, Table) = read().map_err(|error: toml::de::Error| {
            // Not the error's own text: it quotes the line, which can hold a token
            // written there by mistake.
            let problem = match error.span() {
                Some(span) => {
                    let line = content[..span.start].matches('\n').count() + 1;
                    format!("line {line}: {}", without_text(error.message()))
                }
                None => without_text(error.message()).into_owned(),
            };
            malformed(&[&path], &problem)
        })?;
        // Only here, because merging takes such names of two files for one.
        config
            .validate_names()
            .map_err(|problem| malformed(&[&path], &problem.message))?;
        Ok((Self { path, table }, config.include))
    }

    /// What is at this place, if anything.
    fn get(&self, place: &[&str]) -> Option<&Value> {
        let (last, tables) = place.split_last()?;
        let mut table = &self.table;
        for (depth, key) in tables.iter().enumerate() {
            table = find(table, &place[..depth], key)?.as_table()?;
        }
        find(table, tables, last)
    }
}

/// What the table at this place has for a key.
fn find<'a>(table: &'a Table, place: &[&str], key: &str) -> Option<&'a Value> {
    table.get(key).or_else(|| {
        let mut entries = table.iter().filter(|_| ignores_case(place));
        let (_, value) = entries.find(|(other, _)| is_same_name(other, key))?;
        Some(value)
    })
}

/// Tables are merged by key at every level, and any other value is replaced.
/// `place` is where both tables are.
fn merge(into: &mut Table, from: &Table, place: &[&str]) {
    if ignores_case(place) {
        respell(into, from);
    }
    for (key, value) in from {
        match (into.get_mut(key), value) {
            (Some(Value::Table(into)), Value::Table(from)) => {
                merge(into, from, &[place, &[key]].concat());
            }
            _ => {
                into.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Gives the keys of `into` the case they have in `from`. If `into` has a key in that
/// case too, the other one goes, or it could still win.
fn respell(into: &mut Table, from: &Table) {
    for key in from.keys() {
        let mut others = into.keys().filter(|other| !from.contains_key(*other));
        let other = others.find(|other| is_same_name(other, key)).cloned();
        if let Some(value) = other.and_then(|other| into.remove(&other))
            && !into.contains_key(key)
        {
            into.insert(key.clone(), value);
        }
    }
}

/// Whether case doesn't matter in the keys of the table at this place: they are
/// names of states or hosts.
fn ignores_case(place: &[&str]) -> bool {
    matches!(
        place,
        ["forge" | "state_map"] | ["tracker" | "project", _, "state_map"]
    )
}

fn is_same_name(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// A key as TOML has it in the name of a table.
fn spelled(key: &str) -> String {
    let is_bare = |char: char| char.is_ascii_alphanumeric() || "-_".contains(char);
    if !key.is_empty() && key.chars().all(is_bare) {
        key.to_owned()
    } else {
        format!("{key:?}")
    }
}

/// The message for a value of the wrong type without the value, if that is text: it
/// can be a token.
fn without_text(message: &str) -> Cow<'_, str> {
    match message.rsplit_once(", expected ") {
        Some((found, expected)) if found.starts_with("invalid type: string") => {
            format!("invalid type: string, expected {expected}").into()
        }
        _ => message.into(),
    }
}

/// The content of a file, or None if it doesn't exist.
pub fn read_if_there(file: &Path) -> Result<Option<String>, Error> {
    match fs::read_to_string(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        content => content.map(Some).map_err(|error| unreadable(file, &error)),
    }
}

pub fn unreadable(file: &Path, error: &io::Error) -> Error {
    Error::new(
        Kind::Config,
        format!("can't read {}: {error}", file.display()),
    )
}

fn malformed(files: &[&Path], problem: &str) -> Error {
    let files: Vec<_> = files
        .iter()
        .map(|file| file.display().to_string())
        .collect();
    let message = format!("{}: {problem}", files.join(" and "));
    Error::new(Kind::Config, message)
}

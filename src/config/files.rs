//! The files of one config: `config.toml` and the ones it includes.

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

/// Something wrong in a config, and the places it is at. A place is the keys
/// that lead to it.
#[derive(Debug)]
pub struct Problem {
    message: String,
    places: Vec<Vec<String>>,
}

impl Problem {
    /// A problem of a whole table.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            places: vec![Vec::new()],
        }
    }

    /// A problem of some keys in a table.
    pub fn of(keys: &[&str], message: impl Into<String>) -> Self {
        let places = keys.iter().map(|key| vec![(*key).to_owned()]);
        Self::at(places, message)
    }

    pub fn at(places: impl IntoIterator<Item = Vec<String>>, message: impl Into<String>) -> Self {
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
            let content = match fs::read_to_string(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    files.missing.push(path);
                    continue;
                }
                content => content.map_err(|error| unreadable(&path, &error))?,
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
            merge(&mut merged, &file.table);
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
        malformed(&self.of(&problem.places), &problem.message)
    }

    /// The same as a text to warn with.
    pub fn warning(&self, problem: &Problem) -> String {
        self.error(problem).message
    }

    /// The files that these places are in, or else the main one.
    fn of(&self, places: &[Vec<String>]) -> Vec<&Path> {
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

    /// The files that have something at this place. Of a value, that is only the one
    /// that counts, except that no `state_category` wins over another.
    fn having(&self, place: &[&str]) -> Vec<&Path> {
        let mut found: Vec<&Path> = Vec::new();
        for file in &self.present {
            let Some(value) = file.get(place) else {
                continue;
            };
            if !value.is_none_or(Value::is_table) && place != [STATE_CATEGORY] {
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
                    format!("line {line}: {}", error.message())
                }
                None => error.message().to_owned(),
            };
            malformed(&[&path], &problem)
        })?;
        Ok((Self { path, table }, config.include))
    }

    /// What is at this place, if anything. The inner None is the whole file.
    fn get(&self, place: &[&str]) -> Option<Option<&Value>> {
        let Some((first, rest)) = place.split_first() else {
            return Some(None);
        };
        let mut value = self.table.get(*first)?;
        for key in rest {
            value = value.as_table()?.get(*key)?;
        }
        Some(Some(value))
    }
}

/// Tables are merged by key at every level, and any other value is replaced.
fn merge(into: &mut Table, from: &Table) {
    for (key, value) in from {
        match (into.get_mut(key), value) {
            (Some(Value::Table(into)), Value::Table(from)) => merge(into, from),
            _ => {
                into.insert(key.clone(), value.clone());
            }
        }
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

//! `config.toml`: what the user chose. moira only reads it.
#![expect(
    dead_code,
    reason = "everything is checked here, but the dashboard and the daemon aren't there yet to use it"
)]

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::clock::Time;
use crate::error::{Error, Kind};
use crate::forge::{self, Location, Repository};
use crate::github;
use crate::issue_key::KeyFormat;
use crate::keys::Keys;
use crate::token::{self, Service, Token};
use crate::tracker::Issue;
use crate::xdg;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub refresh: Refresh,
    #[serde(default)]
    pub dashboard: Dashboard,
    /// In the order that means "forward". Once read, every kind has one.
    #[serde(default, rename = "state_category")]
    pub state_categories: Vec<StateCategory>,
    #[serde(default)]
    state_map: StateMap,
    /// By the name of the account.
    #[serde(default, rename = "tracker")]
    pub accounts: BTreeMap<Text, Account>,
    /// By host.
    #[serde(default, rename = "forge")]
    forges: BTreeMap<Text, ForgeAccess>,
    /// The one of github.com, which needs no table.
    #[serde(skip)]
    default_forge: ForgeAccess,
    /// By the path of the Project's main worktree.
    #[serde(default, rename = "project")]
    projects: BTreeMap<AbsolutePath, Binding>,
    #[serde(default)]
    pub keys: Keys,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refresh {
    #[serde(default)]
    pub interval: Interval,
}

impl Refresh {
    /// How old something fetched has to be for an automatic refresh, in
    /// milliseconds. None if there are no automatic ones.
    pub fn max_age(&self) -> Option<Time> {
        let interval = self.interval.0?;
        Some(Time::try_from(interval.as_millis()).unwrap_or(Time::MAX))
    }

    /// The same for what isn't on the user's screen: at least 5 minutes.
    pub fn max_age_unseen(&self) -> Option<Time> {
        Some(self.max_age()?.max(5 * 60 * 1000))
    }
}

/// How often network sources are refreshed. None is never.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct Interval(pub Option<Duration>);

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dashboard {
    #[serde(default)]
    pub layout: Layout,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Table,
    Detail,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateCategory {
    pub name: Text,
    pub kind: StateKind,
}

/// In the order of an Issue's life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateKind {
    Open,
    Started,
    Done,
    Cancelled,
}

/// The name of a State category for each state name of a tracker. Case doesn't
/// matter in either.
#[derive(Debug, Default, Deserialize)]
struct StateMap(BTreeMap<Text, Text>);

/// A tracker account. A Project's Tracker is one of these with the scope of
/// its binding.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub kind: TrackerKind,
    pub base_url: Option<BaseUrl>,
    token_file: Option<AbsolutePath>,
    token_command: Option<Text>,
    pub start_state: Option<Text>,
    pub start_on_open: Option<bool>,
    #[serde(default)]
    state_map: StateMap,
    #[serde(skip)]
    token: OnceLock<Result<Token, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackerKind {
    Orbit,
    Linear,
    Github,
}

/// The Tracker of one Project.
#[derive(Clone, Copy)]
pub struct TrackerOf<'a> {
    /// The name of the account.
    pub name: &'a Text,
    pub account: &'a Account,
    /// For GitHub it is one repository, or empty if there is none to be found.
    pub scope: &'a [Text],
}

/// How moira gets to the Forge of a host.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeAccess {
    base_url: Option<BaseUrl>,
    token_file: Option<AbsolutePath>,
    token_command: Option<Text>,
    #[serde(skip)]
    token: OnceLock<Result<Token, String>>,
}

/// What the config says about one Project. It doesn't make it a Project.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    name: Option<Text>,
    pub account: Option<Text>,
    pub scope: Option<Vec<Text>>,
    /// Where its PRs are, if `origin` doesn't tell.
    forge: Option<Location>,
    pub start_state: Option<Text>,
    pub start_on_open: Option<bool>,
    #[serde(default)]
    state_map: StateMap,
    /// The repository of the Forge as a scope, for GitHub without its own.
    #[serde(skip)]
    default_scope: OnceLock<Vec<Text>>,
}

/// Text that isn't empty.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct Text(String);

/// A path in the one spelling git uses too, so that paths can be compared.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
struct AbsolutePath(String);

#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "String")]
pub struct BaseUrl(String);

impl Config {
    /// Reads the user's own config, which doesn't have to exist, and warns about
    /// Projects that are gone.
    pub fn load() -> Result<Self, Error> {
        let config = Self::load_quietly()?;
        for AbsolutePath(path) in config.projects.keys() {
            if let Some(file) = own_file().filter(|_| !Path::new(path).exists()) {
                let file = file.display();
                eprintln!("warning: {file}: [project.{path:?}]: this path doesn't exist");
            }
        }
        Ok(config)
    }

    /// The same without the warnings, for whoever reads it again and again.
    pub fn load_quietly() -> Result<Self, Error> {
        let Some(file) = own_file() else {
            return Self::parse("").map_err(|problem| Error::new(Kind::Config, problem));
        };
        let config = match fs::read_to_string(&file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            config => config.map_err(|error| unreadable(&file, &error))?,
        };
        Self::parse(&config).map_err(|problem| malformed(&file, &problem))
    }

    /// Checks a file on its own: it can be meant for another machine, so the
    /// paths and tokens it names don't matter.
    pub fn check(file: &Path) -> Result<(), Error> {
        let config = fs::read_to_string(file).map_err(|error| unreadable(file, &error))?;
        Self::parse(&config).map_err(|problem| malformed(file, &problem))?;
        Ok(())
    }

    fn parse(toml: &str) -> Result<Self, String> {
        // Not the error's own text: it quotes the line, which can hold a token
        // written there by mistake.
        let mut config: Self = toml::from_str(toml).map_err(|error| match error.span() {
            Some(span) => {
                let line = toml[..span.start].matches('\n').count() + 1;
                format!("line {line}: {}", error.message())
            }
            None => error.message().to_owned(),
        })?;
        config.complete_state_categories()?;
        config.validate()?;
        Ok(config)
    }

    /// Adds a category for each State kind without one, so that every state
    /// has a category to fall into.
    fn complete_state_categories(&mut self) -> Result<(), String> {
        let categories = &mut self.state_categories;
        no_duplicates(categories.iter().map(|category| &category.name))
            .map_err(|problem| format!("[[state_category]]: {problem}"))?;
        for (kind, name) in [
            (StateKind::Open, "Open"),
            (StateKind::Started, "Started"),
            (StateKind::Done, "Done"),
            (StateKind::Cancelled, "Cancelled"),
        ] {
            if categories.iter().any(|category| category.kind == kind) {
                continue;
            }
            if categories.iter().any(|category| category.name.is(name)) {
                return Err(format!(
                    "[[state_category]]: {name:?} has another kind, so add a category of the \
                     kind {}",
                    name.to_lowercase()
                ));
            }
            let place = categories
                .iter()
                .position(|category| category.kind > kind)
                .unwrap_or(categories.len());
            let name = Text(name.to_owned());
            categories.insert(place, StateCategory { name, kind });
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        self.keys.validate()?;
        self.validate_state_map(&self.state_map)
            .map_err(|problem| format!("[state_map]: {problem}"))?;
        for (Text(name), account) in &self.accounts {
            self.validate_account(account)
                .map_err(|problem| format!("[tracker.{name}]: {problem}"))?;
        }
        for (Text(host), forge) in &self.forges {
            one_token_source(forge.token_file.as_ref(), forge.token_command.as_ref())
                .map_err(|problem| format!("[forge.{host:?}]: {problem}"))?;
        }
        for (AbsolutePath(path), binding) in &self.projects {
            self.validate_binding(binding)
                .map_err(|problem| format!("[project.{path:?}]: {problem}"))?;
        }
        Ok(())
    }

    fn validate_state_map(&self, StateMap(map): &StateMap) -> Result<(), String> {
        no_duplicates(map.keys())?;
        for (Text(state), Text(name)) in map {
            if self.category_named(name).is_none() {
                return Err(format!(
                    "{state:?} maps to {name:?}, which isn't a state_category"
                ));
            }
        }
        Ok(())
    }

    fn validate_account(&self, account: &Account) -> Result<(), String> {
        // Orbit is self-hosted, so it has no default.
        if account.kind == TrackerKind::Orbit && account.base_url.is_none() {
            return Err("base_url is missing".to_owned());
        }
        one_token_source(account.token_file.as_ref(), account.token_command.as_ref())?;
        self.validate_state_map(&account.state_map)
            .map_err(|problem| format!("state_map: {problem}"))
    }

    fn validate_binding(&self, binding: &Binding) -> Result<(), String> {
        let scoped = binding
            .scope
            .as_ref()
            .is_some_and(|scope| !scope.is_empty());
        match &binding.account {
            Some(name) => {
                let account = self
                    .accounts
                    .get(name)
                    .ok_or_else(|| format!("there is no [tracker.{}]", name.0))?;
                match (account.kind, binding.scope.as_deref()) {
                    // A key such as `#42` doesn't say which repository it is of.
                    (TrackerKind::Github, Some(scope)) if scoped => match scope {
                        [Text(repository)] if Repository::parse(repository).is_some() => {}
                        _ => {
                            let problem =
                                "a GitHub scope is one repository, such as [\"owner/name\"]";
                            return Err(problem.to_owned());
                        }
                    },
                    // It defaults to the Forge's repository.
                    (TrackerKind::Github, _) => {}
                    _ if !scoped => return Err("scope is missing".to_owned()),
                    _ => {}
                }
            }
            None if scoped => return Err("scope needs an account".to_owned()),
            None => {}
        }
        if let Some(Location { host, .. }) = &binding.forge
            && self.forge_access(host).is_none()
        {
            return Err(format!("forge: there is no [forge.{host:?}]"));
        }
        self.validate_state_map(&binding.state_map)
            .map_err(|problem| format!("state_map: {problem}"))
    }

    /// Where the config says the PRs of the Project at this path are.
    pub fn chosen_forge(&self, path: &str) -> Option<&Location> {
        self.binding(path)?.forge.as_ref()
    }

    /// The host as the config spells it and how to get to its Forge. None if
    /// moira knows no Forge there.
    pub fn forge_access(&self, host: &str) -> Option<(&str, &ForgeAccess)> {
        let mut forges = self.forges.iter();
        let configured = forges.find(|(name, _)| name.is(host));
        let configured = configured.map(|(name, access)| (name.as_str(), access));
        let default = || (github::HOST, &self.default_forge);
        configured.or_else(|| host.eq_ignore_ascii_case(github::HOST).then(default))
    }

    /// The name chosen for the Project at this path.
    pub fn project_name(&self, path: &str) -> Option<&str> {
        Some(&self.binding(path)?.name.as_ref()?.0)
    }

    pub fn binding(&self, path: &str) -> Option<&Binding> {
        self.projects.get(&AbsolutePath(path.to_owned()))
    }

    /// How the Issue keys of the Project at this path look. None without a Tracker.
    pub fn key_format(&self, path: &str) -> Option<KeyFormat<'_>> {
        let (_, account, binding) = self.bound(path)?;
        Some(match account.kind {
            TrackerKind::Orbit | TrackerKind::Linear => {
                KeyFormat::Prefixed(binding.scope.as_deref().unwrap_or_default())
            }
            TrackerKind::Github => KeyFormat::Number,
        })
    }

    /// The account of the Project at this path with its name, and the binding.
    fn bound(&self, path: &str) -> Option<(&Text, &Account, &Binding)> {
        let binding = self.binding(path)?;
        let (name, account) = self.accounts.get_key_value(binding.account.as_ref()?)?;
        Some((name, account, binding))
    }

    fn account(&self, path: &str) -> Option<&Account> {
        let (_, account, _) = self.bound(path)?;
        Some(account)
    }

    /// The Tracker of the Project at this path, if it has one. The first time,
    /// this can ask git for the default scope.
    pub fn tracker(&self, path: &str) -> Option<TrackerOf<'_>> {
        let (name, account, binding) = self.bound(path)?;
        let mut scope = binding.scope.as_deref().unwrap_or_default();
        if scope.is_empty() && account.kind == TrackerKind::Github {
            scope = binding.default_scope.get_or_init(|| {
                let host = account.github_host();
                let chosen = binding.forge.as_ref();
                let chosen = chosen.filter(|forge| forge.host.eq_ignore_ascii_case(host));
                let repository = match chosen {
                    Some(forge) => Some(forge.repository.clone()),
                    None => forge::repository(path, host),
                };
                let scope = repository.map(|repository| Text(repository.to_string()));
                scope.into_iter().collect()
            });
        }
        Some(TrackerOf {
            name,
            account,
            scope,
        })
    }

    /// The state a Start moves the Issues of this Project to, if it was chosen.
    pub fn start_state(&self, project: &str) -> Option<&Text> {
        let own = self.binding(project)?.start_state.as_ref();
        own.or_else(|| self.account(project)?.start_state.as_ref())
    }

    /// Whether making an Issue's Worktree in this Project Starts the Issue.
    pub fn starts_on_open(&self, project: &str) -> bool {
        let own = self.binding(project).and_then(|own| own.start_on_open);
        let account = || self.account(project)?.start_on_open;
        own.or_else(account).unwrap_or(true)
    }

    /// The State category of a tracker's state, in the Project at this path.
    /// `native` is the kind the tracker itself gives the state.
    pub fn state_category(&self, project: &str, state: &str, native: StateKind) -> &StateCategory {
        let binding = self.binding(project);
        let account = self.account(project);
        let maps = [
            binding.map(|binding| &binding.state_map),
            account.map(|account| &account.state_map),
            Some(&self.state_map),
        ];
        maps.into_iter()
            .flatten()
            .find_map(|map| map.get(state))
            .and_then(|name| self.category_named(name))
            .or_else(|| {
                let mut categories = self.state_categories.iter();
                categories.find(|category| category.kind == native)
            })
            .expect("every kind has a category")
    }

    /// Whether an Issue of the Project at this path is done or cancelled.
    pub fn is_done_or_cancelled(&self, project: &str, issue: &Issue) -> bool {
        let category = self.state_category(project, &issue.state, issue.native_kind);
        matches!(category.kind, StateKind::Done | StateKind::Cancelled)
    }

    fn category_named(&self, name: &str) -> Option<&StateCategory> {
        let mut categories = self.state_categories.iter();
        categories.find(|category| category.name.is(name))
    }
}

/// Where the user's own config is.
fn own_file() -> Option<PathBuf> {
    Some(xdg::config_dir()?.join("config.toml"))
}

fn unreadable(file: &Path, error: &io::Error) -> Error {
    Error::new(
        Kind::Config,
        format!("can't read {}: {error}", file.display()),
    )
}

fn malformed(file: &Path, problem: &str) -> Error {
    Error::new(Kind::Config, format!("{}: {problem}", file.display()))
}

fn no_duplicates<'a>(names: impl Iterator<Item = &'a Text>) -> Result<(), String> {
    let mut seen = HashSet::new();
    for Text(name) in names {
        if !seen.insert(name.to_lowercase()) {
            return Err(format!("{name:?} is there twice, since case is ignored"));
        }
    }
    Ok(())
}

fn one_token_source(file: Option<&AbsolutePath>, command: Option<&Text>) -> Result<(), String> {
    match (file, command) {
        (Some(_), Some(_)) => Err("use either token_file or token_command".to_owned()),
        _ => Ok(()),
    }
}

impl TrackerKind {
    /// Its name for people.
    pub fn name(self) -> &'static str {
        match self {
            Self::Orbit => "Orbit",
            Self::Linear => "Linear",
            Self::Github => "GitHub",
        }
    }
}

impl Account {
    /// The account's token, read the first time it is asked for.
    pub fn token(&self) -> Result<&Token, &str> {
        let service = match self.kind {
            TrackerKind::Orbit => Service::Orbit,
            TrackerKind::Linear => Service::Linear,
            TrackerKind::Github => Service::Github {
                host: self.github_host(),
            },
        };
        read_once(&self.token, &self.token_file, &self.token_command, service)
    }

    /// The host of its repositories, if it is one of GitHub.
    pub fn github_host(&self) -> &str {
        self.base_url.as_ref().map_or(github::HOST, BaseUrl::host)
    }
}

impl ForgeAccess {
    /// Its REST API, which GitHub Enterprise Servers have in one place.
    pub fn api(&self, host: &str) -> Cow<'_, str> {
        match &self.base_url {
            Some(url) => url.as_str().into(),
            None if host.eq_ignore_ascii_case(github::HOST) => github::API.into(),
            None => format!("https://{host}/api/v3").into(),
        }
    }

    /// The token for this host, read the first time it is asked for.
    pub fn token(&self, host: &str) -> Result<&Token, &str> {
        let service = Service::Github { host };
        read_once(&self.token, &self.token_file, &self.token_command, service)
    }
}

fn read_once<'a>(
    token: &'a OnceLock<Result<Token, String>>,
    file: &Option<AbsolutePath>,
    command: &Option<Text>,
    service: Service,
) -> Result<&'a Token, &'a str> {
    let read = || {
        let file = file.as_ref().map(|AbsolutePath(file)| Path::new(file));
        let command = command.as_ref().map(|Text(command)| command.as_str());
        token::read(file, command, service)
    };
    token.get_or_init(read).as_ref().map_err(String::as_str)
}

impl StateMap {
    fn get(&self, state: &str) -> Option<&str> {
        let mut entries = self.0.iter();
        let (_, Text(category)) = entries.find(|(name, _)| name.is(state))?;
        Some(category)
    }
}

impl Default for Interval {
    fn default() -> Self {
        Self(Some(Duration::from_secs(60)))
    }
}

impl TryFrom<String> for Interval {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        const UNREADABLE: &str =
            "the interval must be a time such as \"60s\" or \"5m\", or \"off\"";
        if text == "off" {
            return Ok(Self(None));
        }
        let (number, unit) = [("s", 1), ("m", 60), ("h", 3600)]
            .into_iter()
            .find_map(|(suffix, unit)| Some((text.strip_suffix(suffix)?, unit)))
            .ok_or(UNREADABLE)?;
        let seconds = number
            .parse::<u64>()
            .ok()
            .and_then(|number| number.checked_mul(unit))
            .ok_or(UNREADABLE)?;
        if seconds < 30 {
            return Err("the interval must be at least 30s, or \"off\"");
        }
        Ok(Self(Some(Duration::from_secs(seconds))))
    }
}

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether it is this name, whatever the case.
    pub fn is(&self, name: &str) -> bool {
        self.0.to_lowercase() == name.to_lowercase()
    }
}

impl TryFrom<String> for Text {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.trim().is_empty() {
            return Err("this can't be empty");
        }
        Ok(Self(text))
    }
}

// The messages don't repeat the value, which can be a token put in
// `token_file` by mistake.
impl TryFrom<String> for AbsolutePath {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let path = Path::new(&text);
        if !path.is_absolute() {
            return Err("this isn't an absolute path");
        }
        if path.components().collect::<PathBuf>().as_os_str() != path.as_os_str() {
            return Err("write this path without needless slashes and dots");
        }
        Ok(Self(text))
    }
}

impl BaseUrl {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The host as `gh` knows it: GitHub's API has its own.
    fn host(&self) -> &str {
        let (_, rest) = self.0.split_once("://").expect("a base URL has a scheme");
        let host = rest.split(['/', ':']).next().unwrap_or(rest);
        host.strip_prefix("api.").unwrap_or(host)
    }
}

impl TryFrom<String> for BaseUrl {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let rest = text
            .strip_prefix("https://")
            .or_else(|| text.strip_prefix("http://"));
        match rest {
            Some(rest) if !rest.is_empty() && !rest.starts_with('/') => Ok(Self(text)),
            _ => Err("a base_url starts with https:// or http://"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATES: &str = r#"
        [[state_category]]
        name = "Todo"
        kind = "open"
        [[state_category]]
        name = "Doing"
        kind = "started"
        [[state_category]]
        name = "Review"
        kind = "started"
        [[state_category]]
        name = "QA"
        kind = "started"

        [state_map]
        "In Review" = "Review"
        "Blocked" = "Todo"

        [tracker.work]
        kind = "linear"
        [tracker.work.state_map]
        "in review" = "QA"
        "Testing" = "QA"

        [project."/bound"]
        account = "work"
        scope = ["ENG"]
        [project."/special"]
        account = "work"
        scope = ["OPS"]
        state_map = { "IN REVIEW" = "Doing" }
    "#;

    #[test]
    fn a_state_is_mapped_by_the_project_then_the_account_then_globally() {
        let config = Config::parse(STATES).unwrap();
        for (project, state, category) in [
            ("/special", "In Review", "Doing"),
            ("/special", "testing", "QA"),
            ("/special", "BLOCKED", "Todo"),
            ("/bound", "In Review", "QA"),
            ("/bound", "Blocked", "Todo"),
            ("/unbound", "In Review", "Review"),
            ("/unbound", "Testing", "Doing"),
        ] {
            let found = config.state_category(project, state, StateKind::Started);
            assert_eq!(found.name.as_str(), category, "{state} in {project}");
        }
    }

    #[test]
    fn an_unmapped_state_falls_into_the_first_category_of_its_kind() {
        let config = Config::parse(STATES).unwrap();
        for (native, category) in [
            (StateKind::Open, "Todo"),
            (StateKind::Started, "Doing"),
            // Not in the list, so moira's own.
            (StateKind::Done, "Done"),
            (StateKind::Cancelled, "Cancelled"),
        ] {
            let found = config.state_category("/bound", "Whatever", native);
            assert_eq!(found.name.as_str(), category);
            assert_eq!(found.kind, native);
        }
    }

    fn categories(toml: &str) -> Vec<(String, StateKind)> {
        let categories = Config::parse(toml).unwrap().state_categories;
        let pair = |category: StateCategory| (category.name.0, category.kind);
        categories.into_iter().map(pair).collect()
    }

    #[test]
    fn the_state_categories_default_to_the_four_kinds() {
        assert_eq!(
            categories(""),
            [
                ("Open".to_owned(), StateKind::Open),
                ("Started".to_owned(), StateKind::Started),
                ("Done".to_owned(), StateKind::Done),
                ("Cancelled".to_owned(), StateKind::Cancelled),
            ]
        );
    }

    #[test]
    fn a_kind_without_a_category_gets_one_in_its_place() {
        let toml = "[[state_category]]\nname = \"Doing\"\nkind = \"started\"\n\
                    [[state_category]]\nname = \"Dropped\"\nkind = \"cancelled\"";
        assert_eq!(
            categories(toml),
            [
                ("Open".to_owned(), StateKind::Open),
                ("Doing".to_owned(), StateKind::Started),
                ("Done".to_owned(), StateKind::Done),
                ("Dropped".to_owned(), StateKind::Cancelled),
            ]
        );

        let taken = "[[state_category]]\nname = \"done\"\nkind = \"started\"";
        let problem = Config::parse(taken).unwrap_err();
        assert!(
            problem.contains("add a category of the kind done"),
            "{problem}"
        );
    }

    #[test]
    fn reads_the_refresh_interval() {
        for (text, seconds) in [
            ("30s", Some(30)),
            ("5m", Some(300)),
            ("1h", Some(3600)),
            ("off", None),
        ] {
            let config = Config::parse(&format!("[refresh]\ninterval = {text:?}")).unwrap();
            assert_eq!(config.refresh.interval.0, seconds.map(Duration::from_secs));
        }
        let default = Config::parse("").unwrap().refresh.interval;
        assert_eq!(default.0, Some(Duration::from_secs(60)));
    }

    #[test]
    fn a_long_interval_also_counts_for_what_nobody_sees() {
        for (text, seen, unseen) in [
            ("60s", Some(60), Some(300)),
            ("10m", Some(600), Some(600)),
            ("off", None, None),
        ] {
            let config = Config::parse(&format!("[refresh]\ninterval = {text:?}")).unwrap();
            let milliseconds = |seconds: Option<Time>| seconds.map(|seconds| seconds * 1000);
            assert_eq!(config.refresh.max_age(), milliseconds(seen));
            assert_eq!(config.refresh.max_age_unseen(), milliseconds(unseen));
        }
    }

    #[test]
    fn a_token_is_read_once() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("token");
        fs::write(&file, "first\n").unwrap();
        let toml = format!("[tracker.work]\nkind = \"linear\"\ntoken_file = {file:?}");
        let config = Config::parse(&toml).unwrap();
        let account = config.accounts.values().next().unwrap();

        assert_eq!(account.token().unwrap().secret(), "first");
        fs::write(&file, "second\n").unwrap();
        assert_eq!(account.token().unwrap().secret(), "first");
        assert!(!format!("{config:?}").contains("first"));
    }

    #[test]
    fn gh_is_asked_about_the_host_behind_the_api() {
        for (url, host) in [
            ("https://api.github.com", "github.com"),
            ("https://github.example.com/api/v3", "github.example.com"),
            ("http://127.0.0.1:8080/", "127.0.0.1"),
        ] {
            assert_eq!(BaseUrl::try_from(url.to_owned()).unwrap().host(), host);
        }
    }
}

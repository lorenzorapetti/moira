//! Where the tokens of Trackers and Forges come from. A token must never reach
//! an error, a log or a file.

use std::env;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::process::output_within;

/// How long `token_command` or `gh` may take.
const TIMEOUT: Duration = Duration::from_secs(10);

pub struct Token(String);

impl Token {
    /// The token itself, for a request and nothing else.
    #[cfg_attr(not(test), expect(dead_code, reason = "no Tracker or Forge asks yet"))]
    pub fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("Token(..)")
    }
}

/// What a token is for, which decides where else moira looks for one.
#[derive(Clone, Copy)]
pub enum Service<'a> {
    Orbit,
    Linear,
    Github { host: &'a str },
}

impl Service<'_> {
    fn variables(self) -> &'static [&'static str] {
        match self {
            Self::Orbit => &["ORBIT_TOKEN"],
            Self::Linear => &["LINEAR_API_KEY"],
            Self::Github { .. } => &["GH_TOKEN", "GITHUB_TOKEN"],
        }
    }
}

/// Finds a token: the one of the config's own `token_file` or
/// `token_command`, else the environment's, else `gh`'s for GitHub. If the
/// config names a source, that one has to work: another could be stale or
/// belong to another account.
pub fn read(file: Option<&Path>, command: Option<&str>, service: Service) -> Result<Token, String> {
    let variable = |name: &str| env::var(name).ok();
    read_with(file, command, service, variable, gh_token)
}

fn read_with(
    file: Option<&Path>,
    command: Option<&str>,
    service: Service,
    variable: impl Fn(&str) -> Option<String>,
    gh: impl FnOnce(&str) -> Result<String, String>,
) -> Result<Token, String> {
    if let Some(file) = file {
        let source = format!("token_file {}", file.display());
        let content =
            fs::read_to_string(file).map_err(|error| format!("can't read {source}: {error}"))?;
        return clean(&content, &source);
    }
    if let Some(script) = command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        return clean(&output(command, "token_command")?, "token_command");
    }
    let names = service.variables();
    for name in names {
        // An empty variable counts as unset.
        if let Some(value) = variable(name).filter(|value| !value.trim().is_empty()) {
            return clean(&value, name);
        }
    }
    let missing = format!(
        "no token: set token_file or token_command in the config, or {}",
        names.join(" or ")
    );
    match service {
        Service::Github { host } => {
            let token = gh(host).map_err(|reason| format!("{missing} ({reason})"))?;
            clean(&token, "`gh auth token`")
        }
        _ => Err(missing),
    }
}

fn gh_token(host: &str) -> Result<String, String> {
    let mut command = Command::new("gh");
    command.args(["auth", "token", "--hostname", host]);
    output(command, "`gh auth token`")
}

/// The output of a command that prints a token. A failure leaves out what it
/// printed.
fn output(command: Command, name: &str) -> Result<String, String> {
    let output = output_within(TIMEOUT, command)
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => format!("{name} failed: it isn't installed"),
            _ => format!("{name} failed: {error}"),
        })?
        .ok_or_else(|| format!("{name} failed: it took over {} s", TIMEOUT.as_secs()))?;
    if !output.status.success() {
        return Err(format!("{name} failed: {}", output.status));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("{name} didn't print text"))
}

fn clean(text: &str, source: &str) -> Result<Token, String> {
    let token = text.trim();
    if token.is_empty() {
        return Err(format!("{source} gave an empty token"));
    }
    // It has to fit in an HTTP header.
    if token.contains(|character: char| character.is_control()) {
        return Err(format!("{source} gave more than a token"));
    }
    Ok(Token(token.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GITHUB: Service = Service::Github { host: "github.com" };

    /// Every variable is set, to its own name. `gh` answers with the host.
    fn with_everything(file: Option<&Path>, command: Option<&str>, service: Service) -> String {
        let variable = |name: &str| Some(name.to_owned());
        let gh = |host: &str| Ok(format!("gh for {host}"));
        let token = read_with(file, command, service, variable, gh).unwrap();
        token.secret().to_owned()
    }

    #[test]
    fn the_configs_own_source_wins() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("token");
        fs::write(&file, "from-file\n").unwrap();

        for service in [Service::Orbit, Service::Linear, GITHUB] {
            assert_eq!(with_everything(Some(&file), None, service), "from-file");
            let command = Some("echo from-command");
            assert_eq!(with_everything(None, command, service), "from-command");
        }
    }

    #[test]
    fn then_the_environment() {
        assert_eq!(with_everything(None, None, Service::Orbit), "ORBIT_TOKEN");
        assert_eq!(
            with_everything(None, None, Service::Linear),
            "LINEAR_API_KEY"
        );
        assert_eq!(with_everything(None, None, GITHUB), "GH_TOKEN");

        // An empty variable counts as unset.
        let variable = |name: &str| match name {
            "GH_TOKEN" => Some(String::new()),
            name => Some(name.to_owned()),
        };
        let gh = |_: &str| panic!("gh isn't needed");
        let token = read_with(None, None, GITHUB, variable, gh).unwrap();
        assert_eq!(token.secret(), "GITHUB_TOKEN");
    }

    #[test]
    fn then_gh_for_github_only() {
        let unset = |_: &str| None;
        let gh = |host: &str| Ok(format!("gh for {host}\n"));
        let token = read_with(None, None, GITHUB, unset, gh).unwrap();
        assert_eq!(token.secret(), "gh for github.com");

        let gh = |_: &str| panic!("gh has no such token");
        for (service, variable) in [
            (Service::Orbit, "ORBIT_TOKEN"),
            (Service::Linear, "LINEAR_API_KEY"),
        ] {
            let reason = read_with(None, None, service, unset, gh).unwrap_err();
            assert!(reason.ends_with(variable), "{reason}");
        }

        let gh = |_: &str| Err("logged out".to_owned());
        let reason = read_with(None, None, GITHUB, unset, gh).unwrap_err();
        assert!(
            reason.contains("GH_TOKEN or GITHUB_TOKEN (logged out)"),
            "{reason}"
        );
    }

    #[test]
    fn a_broken_source_is_an_error_that_does_not_show_the_token() {
        let folder = tempfile::tempdir().unwrap();
        let variable = |name: &str| Some(name.to_owned());
        let gh = |_: &str| Ok("gh".to_owned());

        let gone = folder.path().join("gone");
        let reason = read_with(Some(&gone), None, GITHUB, variable, gh).unwrap_err();
        assert!(reason.contains("can't read token_file"), "{reason}");

        for (command, expected) in [
            ("echo hunter2; echo hunter2 >&2; exit 3", "exit status: 3"),
            ("echo hunter2; echo more", "more than a token"),
            ("true", "an empty token"),
        ] {
            let reason = read_with(None, Some(command), GITHUB, variable, gh).unwrap_err();
            assert!(reason.contains(expected), "{reason}");
            assert!(!reason.contains("hunter2"), "{reason}");
        }
    }

    #[test]
    fn a_token_is_hidden_when_debugged() {
        assert_eq!(format!("{:?}", Token("hunter2".to_owned())), "Token(..)");
    }
}

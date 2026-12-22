//! The Forge of a Project, found from its git remote.

use std::fmt::{self, Display, Formatter};

use crate::project;

/// A repository of a Forge, written `owner/name`.
#[derive(Debug, PartialEq)]
pub struct Repository {
    pub owner: String,
    pub name: String,
}

impl Repository {
    pub fn parse(text: &str) -> Option<Self> {
        let is_part = |part: &str| !part.is_empty() && !part.contains(char::is_whitespace);
        let (owner, name) = text.split_once('/')?;
        let is_valid = is_part(owner) && is_part(name) && !name.contains('/');
        is_valid.then(|| Self {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }
}

impl Display for Repository {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// The repository on this host the Project's `origin` points to.
pub fn repository(project: &str, host: &str) -> Option<Repository> {
    let url = project::origin(project)?;
    let (found, repository) = parse(&url)?;
    found.eq_ignore_ascii_case(host).then_some(repository)
}

/// The host and repository in the URL of a remote.
fn parse(url: &str) -> Option<(&str, Repository)> {
    let (host, path) = match url.split_once("://") {
        Some((_, rest)) => {
            let (host, path) = rest.split_once('/')?;
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            (host.split(':').next()?, path)
        }
        // The short form of ssh, such as `git@github.com:owner/name.git`.
        None => {
            let (host, path) = url.split_once(':')?;
            (host.rsplit_once('@').map_or(host, |(_, host)| host), path)
        }
    };
    // Where GitHub takes ssh on the port of https.
    let host = match host {
        "ssh.github.com" => "github.com",
        host => host,
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    Some((host, Repository::parse(path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_names_its_host_and_repository() {
        for (url, found) in [
            ("https://github.com/acme/shop.git", Some("github.com")),
            ("https://github.com/acme/shop", Some("github.com")),
            ("https://github.com/acme/shop/", Some("github.com")),
            ("https://me:secret@github.com/acme/shop", Some("github.com")),
            ("git@github.com:acme/shop.git", Some("github.com")),
            ("github.com:acme/shop", Some("github.com")),
            ("ssh://git@github.com/acme/shop.git", Some("github.com")),
            (
                "ssh://git@ssh.github.com:443/acme/shop.git",
                Some("github.com"),
            ),
            (
                "https://git.example.com:8443/acme/shop",
                Some("git.example.com"),
            ),
            ("https://github.com/acme", None),
            ("https://github.com/acme/shop/more", None),
            ("/srv/git/acme/shop.git", None),
            ("../shop", None),
            ("", None),
        ] {
            let repository = || Repository {
                owner: "acme".to_owned(),
                name: "shop".to_owned(),
            };
            let expected = found.map(|host| (host, repository()));
            assert_eq!(parse(url), expected, "{url}");
        }
    }
}

//! The Forge of a Project, found from its git remote.

use crate::project;

/// The repository on this host the Project's `origin` points to, such as
/// `owner/name`.
pub fn repository(project: &str, host: &str) -> Option<String> {
    let url = project::origin(project)?;
    let (found, repository) = parse(&url)?;
    found.eq_ignore_ascii_case(host).then_some(repository)
}

/// The host and repository in the URL of a remote.
fn parse(url: &str) -> Option<(&str, String)> {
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
    is_repository(path).then(|| (host, path.to_owned()))
}

/// Whether this looks like `owner/name`.
pub fn is_repository(text: &str) -> bool {
    let is_part = |part: &str| !part.is_empty() && !part.contains(char::is_whitespace);
    let parts = text.split_once('/');
    parts.is_some_and(|(owner, name)| is_part(owner) && is_part(name) && !name.contains('/'))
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
            let expected = found.map(|host| (host, "acme/shop".to_owned()));
            assert_eq!(parse(url), expected, "{url}");
        }
    }
}

//! Which text means an Issue: a pure rule, without asking the Tracker.

use crate::config::Text;

/// How the keys of a Project's Issues look.
#[derive(Clone, Copy, Debug)]
pub enum KeyFormat<'a> {
    /// One of these prefixes and a number, such as `MOIRA-6`.
    Prefixed(&'a [Text]),
    /// Only a number, such as `#42`.
    Number,
}

impl KeyFormat<'_> {
    /// The key an argument means, in the Tracker's own spelling. None if the
    /// argument is a branch.
    pub fn parse(self, argument: &str) -> Option<String> {
        let (key, rest) = match self {
            Self::Prefixed(scope) => prefixed(scope, argument)?,
            Self::Number => numbered(argument.strip_prefix('#')?)?,
        };
        rest.is_empty().then_some(key)
    }

    /// A key such as this Project's, for messages.
    pub fn example(self) -> String {
        match self {
            Self::Prefixed(scope) => {
                let prefix = scope.first().map_or("KEY", Text::as_str);
                format!("{}-12", prefix.to_ascii_uppercase())
            }
            Self::Number => "#42".to_owned(),
        }
    }

    /// The keys a text mentions, each once, in the order they come. `is_ours` says
    /// whether a number from this place is of an Issue of this Project.
    pub fn mentions(self, text: &str, is_ours: impl Fn(Place) -> bool) -> Vec<Mention> {
        let mut found: Vec<Mention> = Vec::new();
        // Whether the mention before this one closes, and where it ends.
        let mut last = (false, 0);
        let mut previous = None;
        for (at, character) in text.char_indices() {
            let before = previous.replace(character);
            let (start, key, rest) = match self {
                Self::Prefixed(scope) => {
                    if before.is_some_and(char::is_alphanumeric) {
                        continue;
                    }
                    let Some((key, rest)) = prefixed(scope, &text[at..]) else {
                        continue;
                    };
                    (at, key, rest)
                }
                Self::Number => {
                    let Some((start, place, key, rest)) = placed(text, at) else {
                        continue;
                    };
                    if !is_ours(place) {
                        continue;
                    }
                    (start, key, rest)
                }
            };
            if rest.starts_with(char::is_alphanumeric) {
                continue;
            }
            let (last_closes, last_end) = last;
            let closes = ends_with_closing_word(&text[..start])
                || (last_closes && start >= last_end && is_and(&text[last_end..start]));
            last = (closes, text.len() - rest.len());
            match found.iter_mut().find(|mention| mention.key == key) {
                Some(mention) => mention.closes |= closes,
                None => found.push(Mention { key, closes }),
            }
        }
        found
    }

    /// The key a branch name seems to be about: the first one in it.
    pub fn guess(self, branch: &str) -> Option<String> {
        let find = |text| match self {
            Self::Prefixed(scope) => prefixed(scope, text),
            Self::Number => numbered(text),
        };
        // Where a word starts. A bare number only counts at the start of a name.
        let starts = |before: char| match self {
            Self::Prefixed(_) => !before.is_alphanumeric(),
            Self::Number => before == '/',
        };
        let after =
            |(at, before): (usize, char)| starts(before).then(|| &branch[at + before.len_utf8()..]);
        std::iter::once(branch)
            .chain(branch.char_indices().filter_map(after))
            .filter_map(find)
            .find(|(_, rest)| !rest.starts_with(char::is_alphanumeric))
            .map(|(key, _)| key)
    }
}

/// Where the number of a GitHub Issue in a text is from. What the text leaves out is
/// that of the PR.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub host: Option<&'a str>,
    /// As in `owner/name#42`.
    pub repository: Option<&'a str>,
}

/// A key in the text of a PR.
#[derive(Debug, PartialEq)]
pub struct Mention {
    pub key: String,
    /// The text says that the PR closes the Issue.
    pub closes: bool,
}

/// The words GitHub and Linear take for closing an Issue.
const CLOSING_WORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

/// Whether what comes next in the text is closed by it, as in `Closes: ENG-12`. The
/// key can be in a link or the URL of the Issue.
fn ends_with_closing_word(text: &str) -> bool {
    let last = text.rsplit(char::is_whitespace).next().unwrap_or_default();
    let text = match last.contains("://") {
        true => &text[..text.len() - last.len()],
        false => text,
    };
    let is_between = |character: char| character.is_whitespace() || ":[(<*_".contains(character);
    let text = text.trim_end_matches(is_between);
    // The mark of a list item, but not the dash in `fix-ENG-12`.
    let text = match text.strip_suffix(['-', '+']) {
        Some(before) if before.ends_with(char::is_whitespace) => before,
        _ => text,
    };
    let text = text.trim_end_matches(is_between);
    let mut words = text.rsplit(|character: char| !character.is_alphanumeric());
    let word = words.next().unwrap_or_default();
    CLOSING_WORDS
        .iter()
        .any(|closing| word.eq_ignore_ascii_case(closing))
}

/// Whether this only joins two keys, as in `Closes ENG-12, ENG-13 and ENG-14`. They can
/// be in a list, in links or in the URLs of the Issues.
fn is_and(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    // The rest of the URL the first key is in.
    let ends_url = |character: char| character.is_whitespace() || ",)>".contains(character);
    let text = match text.starts_with(['/', '?', '#']) {
        true => text.trim_start_matches(|character| !ends_url(character)),
        false => text,
    };
    // The start of the one the second key is in.
    let last = text.rfind(char::is_whitespace).unwrap_or(0);
    let text = match text[last..].rfind("://") {
        Some(at) => text[..last + at].trim_end_matches(char::is_alphanumeric),
        None => text,
    };
    // From the text of a link to its own URL.
    if let Some(label) = text.strip_suffix("](")
        && !label.contains(['[', ']'])
    {
        return true;
    }
    let is_between = |character: char| character.is_whitespace() || ",[]()<>*_".contains(character);
    let mut words = text.split(is_between).filter(|word| !word.is_empty());
    words.all(|word| ["and", "&", "-", "+"].contains(&word))
}

/// The GitHub Issue whose number comes after the `#` or the `/issues/` here. Returns
/// where all of it starts, its place, its key and the rest of the text.
fn placed(text: &str, at: usize) -> Option<(usize, Place<'_>, String, &str)> {
    let before = &text[..at];
    let start = before.trim_end_matches(is_of_repository).len();
    let named = &before[start..];
    if let Some(number) = text[at..].strip_prefix('#') {
        // `&#42;` is a character in HTML.
        if before.ends_with('&') {
            return None;
        }
        let (key, rest) = numbered(number)?;
        let repository = (!named.is_empty()).then_some(named);
        let host = None;
        return Some((start, Place { host, repository }, key, rest));
    }
    let (key, rest) = numbered(text[at..].strip_prefix("/issues/")?)?;
    let (host, repository) = named.strip_prefix("//")?.split_once('/')?;
    let mut schemes = ["https:", "http:"].into_iter();
    let scheme = schemes.find(|scheme| before[..start].ends_with(scheme))?;
    let place = Place {
        host: Some(host),
        repository: Some(repository),
    };
    Some((start - scheme.len(), place, key, rest))
}

/// Whether the character can be in `owner/name`.
fn is_of_repository(character: char) -> bool {
    character.is_alphanumeric() || "-_./".contains(character)
}

/// How long the title's part of a branch name can be, in characters.
const LONGEST_TITLE: usize = 50;

/// The name of a new branch for an Issue, which `guess` finds the key in again.
pub fn branch_name(key: &str, title: &str) -> String {
    let mut name = key.trim_start_matches('#').to_lowercase();
    let title = title.to_lowercase().replace(['\'', '’'], "");
    let words = title.split(|character: char| !character.is_alphanumeric());
    let mut left = LONGEST_TITLE;
    for word in words.filter(|word| !word.is_empty()) {
        let length = word.chars().count();
        if length > left {
            break;
        }
        // With the dash of the next word.
        left = left.saturating_sub(length + 1);
        name.push('-');
        name.push_str(word);
    }
    name
}

/// Splits a key off the start of the text. The case of its prefix is ignored,
/// since branch names are often in lower case.
fn prefixed<'a>(scope: &[Text], text: &'a str) -> Option<(String, &'a str)> {
    scope.iter().find_map(|prefix| {
        let prefix = prefix.as_str();
        let (start, rest) = text.split_at_checked(prefix.len())?;
        if !start.eq_ignore_ascii_case(prefix) {
            return None;
        }
        let (number, rest) = number(rest.strip_prefix('-')?)?;
        Some((format!("{}-{number}", prefix.to_ascii_uppercase()), rest))
    })
}

fn numbered(text: &str) -> Option<(String, &str)> {
    let (number, rest) = number(text)?;
    Some((format!("#{number}"), rest))
}

/// Splits the number of an Issue off the start of the text.
fn number(text: &str) -> Option<(&str, &str)> {
    let end = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, rest) = text.split_at(end);
    (!number.is_empty() && !number.starts_with('0')).then_some((number, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(prefixes: &[&str]) -> Vec<Text> {
        let text = |prefix: &&str| Text::try_from((*prefix).to_owned()).unwrap();
        prefixes.iter().map(text).collect()
    }

    #[test]
    fn an_argument_in_the_projects_key_format_is_a_key() {
        let scope = scope(&["ENG", "OPS2"]);
        for (argument, key) in [
            ("ENG-12", Some("ENG-12")),
            ("eng-12", Some("ENG-12")),
            ("Ops2-7", Some("OPS2-7")),
            // Everything else is a branch.
            ("MOIRA-12", None),
            ("ENG", None),
            ("ENG-", None),
            ("ENG-x", None),
            ("ENG-0", None),
            ("ENG-012", None),
            ("ENG-12-login", None),
            ("ENG12", None),
            ("feature/ENG-12", None),
            ("#12", None),
            ("12", None),
            ("é-12", None),
            ("", None),
        ] {
            let parsed = KeyFormat::Prefixed(&scope).parse(argument);
            assert_eq!(parsed.as_deref(), key, "{argument}");
        }
    }

    #[test]
    fn a_github_key_needs_its_hash() {
        for (argument, key) in [
            ("#42", Some("#42")),
            ("42", None),
            ("#", None),
            ("#0", None),
            ("#42-login", None),
            ("ENG-42", None),
        ] {
            let parsed = KeyFormat::Number.parse(argument);
            assert_eq!(parsed.as_deref(), key, "{argument}");
        }
    }

    #[test]
    fn a_branch_with_a_key_in_it_is_a_guess() {
        let scope = scope(&["ENG", "OPS"]);
        for (branch, key) in [
            ("eng-12-login", Some("ENG-12")),
            ("ENG-12", Some("ENG-12")),
            ("me/eng-12_login", Some("ENG-12")),
            ("fix-ops-3", Some("OPS-3")),
            ("ops-3-after-eng-12", Some("OPS-3")),
            ("é/eng-12", Some("ENG-12")),
            ("challeng-12", None),
            ("eng-12th", None),
            ("eng-login", None),
            ("eng-012", None),
            ("moira-12", None),
            ("login", None),
        ] {
            let guess = KeyFormat::Prefixed(&scope).guess(branch);
            assert_eq!(guess.as_deref(), key, "{branch}");
        }
    }

    /// The keys, with a `!` if the text closes them.
    fn mentions(format: KeyFormat, text: &str) -> String {
        let is_ours = |place: Place| {
            place.host.is_none_or(|host| host == "github.com")
                && place.repository.is_none_or(|name| name == "acme/shop")
        };
        let found = format.mentions(text, is_ours).into_iter();
        let found: Vec<String> = found
            .map(|Mention { key, closes }| format!("{key}{}", if closes { "!" } else { "" }))
            .collect();
        found.join(" ")
    }

    #[test]
    fn a_text_mentions_every_key_of_the_scope() {
        let scope = scope(&["ENG", "OPS"]);
        for (text, keys) in [
            ("Fix the login", ""),
            ("[ENG-12] Fix the login", "ENG-12"),
            ("ENG-12: like OPS-3, not UTF-8 or eng-12", "ENG-12 OPS-3"),
            ("challeng-12, ENG-12th, ENG-012", ""),
            ("Closes ENG-12, after OPS-3", "ENG-12! OPS-3"),
            ("After ENG-12.\n\nFixes: ops-3", "ENG-12 OPS-3!"),
            ("ENG-12 again. Resolved **ENG-12**", "ENG-12!"),
            (
                "closes ENG-1, ENG-2 and ENG-3. ENG-4",
                "ENG-1! ENG-2! ENG-3! ENG-4",
            ),
            ("Closes [ENG-1](https://linear.app/x/issue/ENG-1)", "ENG-1!"),
            ("Closes https://linear.app/x/issue/ENG-1/login", "ENG-1!"),
            // Several of them, in a list or as links.
            ("Closes **ENG-1**, **ENG-2**", "ENG-1! ENG-2!"),
            (
                "Closes:\n* ENG-1\n* ENG-2\n\nSee ENG-3",
                "ENG-1! ENG-2! ENG-3",
            ),
            (
                "Closes:\n- ENG-1\n- ENG-2\n\nSee ENG-3",
                "ENG-1! ENG-2! ENG-3",
            ),
            (
                "Closes [ENG-1](https://linear.app/x/issue/ENG-1), [ENG-2](https://linear.app/x/issue/ENG-2). ENG-3",
                "ENG-1! ENG-2! ENG-3",
            ),
            (
                "Closes [ENG-1: The login](https://linear.app/x/issue/ENG-1/the-login) and [ENG-2: Out](https://linear.app/x/issue/ENG-2/out), not ENG-3",
                "ENG-1! ENG-2! ENG-3",
            ),
            (
                "Closes https://linear.app/x/issue/ENG-1/login, https://linear.app/x/issue/ENG-2/logout",
                "ENG-1! ENG-2!",
            ),
            ("Closes ENG-1 (part of ENG-2)", "ENG-1! ENG-2"),
            (
                "Closes ENG-1, see https://linear.app/x/issue/ENG-2",
                "ENG-1! ENG-2",
            ),
            ("Discloses ENG-1", "ENG-1"),
            ("é ENG-1 é", "ENG-1"),
        ] {
            assert_eq!(mentions(KeyFormat::Prefixed(&scope), text), keys, "{text}");
        }
    }

    #[test]
    fn a_text_mentions_github_issues_by_their_hash() {
        for (text, keys) in [
            ("Fix 42 things", ""),
            ("Fix the login (#42)", "#42"),
            ("Closes #42, #43", "#42! #43!"),
            ("Fixes acme/shop#42", "#42!"),
            (
                "Fixes https://github.com/acme/shop/issues/42#issuecomment-1, https://github.com/acme/shop/issues/43",
                "#42! #43!",
            ),
            ("Fixes acme/other#42", ""),
            ("&#42; and #0 and #12a", ""),
            ("Closes https://github.com/acme/shop/issues/42", "#42!"),
            (
                "Fixes [it](x), <https://github.com/acme/shop/issues/7#issuecomment-1>",
                "#7",
            ),
            ("Closes https://github.com/acme/other/issues/42", ""),
            ("Closes https://example.com/acme/shop/issues/42", ""),
            ("Closes https://github.com/acme/shop/pull/42", ""),
        ] {
            assert_eq!(mentions(KeyFormat::Number, text), keys, "{text}");
        }
    }

    #[test]
    fn a_new_branch_is_named_after_the_key_and_title() {
        let long = "One two three four five six seven eight nine ten eleven twelve";
        for (key, title, name) in [
            ("ENG-12", "Fix the login", "eng-12-fix-the-login"),
            ("#42", "Login", "42-login"),
            (
                "ENG-12",
                "  [API] Don't  retry: 4xx/5xx!",
                "eng-12-api-dont-retry-4xx-5xx",
            ),
            ("ENG-12", "Città è bella", "eng-12-città-è-bella"),
            ("ENG-12", "", "eng-12"),
            ("ENG-12", "...", "eng-12"),
            // It ends with a whole word.
            (
                "ENG-12",
                long,
                "eng-12-one-two-three-four-five-six-seven-eight-nine-ten",
            ),
        ] {
            assert_eq!(branch_name(key, title), name, "{title}");
        }
    }

    /// As `gh issue develop` names them.
    #[test]
    fn a_branch_that_starts_with_a_number_is_a_github_guess() {
        for (branch, key) in [
            ("42-login", Some("#42")),
            ("me/42-login", Some("#42")),
            ("42", Some("#42")),
            ("login-42", None),
            ("42nd-try", None),
            ("0-login", None),
            ("login", None),
        ] {
            let guess = KeyFormat::Number.guess(branch);
            assert_eq!(guess.as_deref(), key, "{branch}");
        }
    }
}

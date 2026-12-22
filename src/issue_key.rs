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

//! The fuzzy search of the dashboard.

/// Where the letters of a search are in the fields of a row, as positions of characters.
pub type Matches<const N: usize> = [Vec<usize>; N];

/// Looks for each word of the query in any of the fields, whatever the case. None if one
/// of the words is in none of them. A field with a word as it is counts before those that
/// only have its letters in that order.
pub fn search<const N: usize>(query: &str, fields: [&str; N]) -> Option<Matches<N>> {
    let fields = fields.map(|field| field.chars().map(fold).collect::<Vec<char>>());
    let mut matches = [const { Vec::new() }; N];
    for word in query.split_whitespace() {
        let word: Vec<char> = word.chars().map(fold).collect();
        let mut found = fields.each_ref().map(|field| find(field, &word));
        if found.iter().all(Option::is_none) {
            found = fields.each_ref().map(|field| find_letters(field, &word));
        }
        if found.iter().all(Option::is_none) {
            return None;
        }
        for (matches, found) in matches.iter_mut().zip(found) {
            matches.extend(found.into_iter().flatten());
        }
    }
    Some(matches)
}

/// One character for each, so that the positions stay right.
fn fold(character: char) -> char {
    let mut lower = character.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(lower), None) => lower,
        _ => character,
    }
}

fn find(field: &[char], word: &[char]) -> Option<Vec<usize>> {
    let start = field.windows(word.len()).position(|part| part == word)?;
    Some((start..start + word.len()).collect())
}

fn find_letters(field: &[char], word: &[char]) -> Option<Vec<usize>> {
    let mut places = field.iter().enumerate();
    word.iter()
        .map(|letter| Some(places.find(|(_, other)| *other == letter)?.0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_word_has_to_be_in_a_field() {
        let fields = ["shop", "eng-12-login", "Fix the Login"];
        for (query, found) in [
            ("", Some([vec![], vec![], vec![]])),
            ("SHOP", Some([vec![0, 1, 2, 3], vec![], vec![]])),
            // As it is, in every field that has it.
            (
                "login",
                Some([vec![], vec![7, 8, 9, 10, 11], vec![8, 9, 10, 11, 12]]),
            ),
            // Only its letters.
            ("lgn", Some([vec![], vec![7, 9, 11], vec![8, 10, 12]])),
            ("shop fix", Some([vec![0, 1, 2, 3], vec![], vec![0, 1, 2]])),
            ("shop pay", None),
            ("nigol", None),
        ] {
            assert_eq!(search(query, fields), found, "{query}");
        }
    }

    #[test]
    fn a_letter_that_gets_longer_in_lower_case_keeps_the_positions() {
        assert_eq!(search("x", ["İx"]), Some([vec![1]]));
    }
}

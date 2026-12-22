//! The lists of a GraphQL API, which look the same in Linear and GitHub.

use serde::Deserialize;

use crate::error::Error;

/// A list that comes in one piece.
#[derive(Deserialize)]
pub struct Nodes<T> {
    pub nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    nodes: Vec<T>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

/// Everything in a list. `read` gets the cursor each page comes after.
pub fn pages<T>(read: impl Fn(Option<&str>) -> Result<Page<T>, Error>) -> Result<Vec<T>, Error> {
    let mut all = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let Page { nodes, page_info } = read(after.as_deref())?;
        all.extend(nodes);
        // The same cursor again would never end.
        if !page_info.has_next_page || page_info.end_cursor == after {
            return Ok(all);
        }
        after = page_info.end_cursor;
    }
}

//! The lists of a GraphQL API, which look the same in Linear and GitHub.

use serde::Deserialize;

use crate::error::Error;

/// A list that comes in one piece.
#[derive(Clone, Deserialize)]
pub struct Nodes<T> {
    pub nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub nodes: Vec<T>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

impl<T> Page<T> {
    /// The cursor the next page comes after, if there is one.
    pub fn next(&self) -> Option<&str> {
        let PageInfo {
            has_next_page,
            end_cursor,
        } = &self.page_info;
        end_cursor.as_deref().filter(|_| *has_next_page)
    }

    /// The same page with something else made of each item.
    pub fn map<U>(self, change: impl FnMut(T) -> U) -> Page<U> {
        Page {
            nodes: self.nodes.into_iter().map(change).collect(),
            page_info: self.page_info,
        }
    }
}

/// Everything in a list. `read` gets the cursor each page comes after.
pub fn pages<T>(read: impl Fn(Option<&str>) -> Result<Page<T>, Error>) -> Result<Vec<T>, Error> {
    rest(read(None)?, read)
}

/// The same for a list whose first page is there already.
pub fn rest<T>(
    first: Page<T>,
    read: impl Fn(Option<&str>) -> Result<Page<T>, Error>,
) -> Result<Vec<T>, Error> {
    let Page {
        nodes: mut all,
        mut page_info,
    } = first;
    while page_info.has_next_page {
        let next = read(page_info.end_cursor.as_deref())?;
        all.extend(next.nodes);
        // The same cursor again would never end.
        if next.page_info.end_cursor == page_info.end_cursor {
            break;
        }
        page_info = next.page_info;
    }
    Ok(all)
}

//! The names of the views, as far as there is room for them.

use std::ops::Range;

use ratatui::style::Stylize;
use ratatui::text::{Line, Span};

use crate::dashboard::app::{App, IssueFilter, View};

struct Header<'a> {
    app: &'a App,
    /// Each with how many rows it has.
    views: Vec<(View, usize)>,
    /// The place of the current view.
    current: usize,
}

/// How much of it to show.
struct Extent {
    /// Also of the views not shown. The current one always has its count.
    has_every_count: bool,
    /// Whose Issues these are and which.
    has_filter: bool,
    /// The places of the views with their names.
    named: Range<usize>,
    /// The signs that there are more views.
    has_ellipses: bool,
}

/// The views, and which Issues are shown. What matters least gives way until the rest
/// fits in this width.
pub fn views_line(app: &App, room: usize) -> Line<'static> {
    let views = app.views().into_iter();
    let views: Vec<(View, usize)> = views
        .map(|view| {
            let count = app.count(&view);
            (view, count)
        })
        .collect();
    let current = views.iter().position(|(view, _)| *view == app.view);
    let header = Header {
        app,
        current: current.unwrap_or(0),
        views,
    };
    let mut extent = Extent {
        has_every_count: true,
        has_filter: true,
        named: 0..header.views.len(),
        has_ellipses: true,
    };
    loop {
        let line = header.line(&extent);
        if line.width() <= room || !header.shrink(&mut extent) {
            return line;
        }
    }
}

impl Header<'_> {
    /// Leaves out the next part. False if only what always stays is left.
    fn shrink(&self, extent: &mut Extent) -> bool {
        let Extent {
            has_every_count,
            has_filter,
            named,
            has_ellipses,
        } = extent;
        let before = self.current - named.start;
        let after = named.end - 1 - self.current;
        if *has_every_count {
            *has_every_count = false;
        } else if *has_filter {
            *has_filter = false;
        } else if before > after {
            named.start += 1;
        } else if after > 0 {
            named.end -= 1;
        } else if *has_ellipses {
            *has_ellipses = false;
        } else {
            return false;
        }
        true
    }

    fn line(&self, extent: &Extent) -> Line<'static> {
        let named = &extent.named;
        let mut spans: Vec<Span> = vec![" ".into()];
        if extent.has_ellipses && named.start > 0 {
            spans.push("… ".dark_gray());
        }
        for (view, count) in &self.views[named.clone()] {
            let has_count = extent.has_every_count || *view == self.app.view;
            spans.extend(self.label(view, has_count.then_some(*count)));
            spans.push(" ".into());
        }
        if extent.has_ellipses && named.end < self.views.len() {
            spans.push("… ".dark_gray());
        }
        if extent.has_filter && self.app.view.shows_issues() {
            spans.push(self.filter().yellow());
        }
        Line::from(spans)
    }

    fn label(&self, view: &View, count: Option<usize>) -> Vec<Span<'static>> {
        let is_current = *view == self.app.view;
        let (name, is_failing) = match view {
            View::Worktrees => ("Worktrees", false),
            View::Tracker(account) => (&**account, self.app.is_failing(account)),
        };
        let count = count.map_or_else(|| " ".to_owned(), |count| format!(" {count} "));
        let color = |text: String| {
            if is_current {
                text.black().on_cyan().bold()
            } else {
                text.dark_gray()
            }
        };
        let mut spans = vec![color(format!(" {name}"))];
        if is_failing {
            let mark = " ⚠".red();
            spans.push(if is_current { mark.on_cyan() } else { mark });
        }
        spans.push(color(count));
        spans
    }

    fn filter(&self) -> String {
        let whose = if self.app.shows_every_issue {
            "everybody's"
        } else {
            "mine"
        };
        let filter = match self.app.issue_filter {
            IssueFilter::All => "",
            IssueFilter::WithWorktree => ", with a Worktree",
            IssueFilter::WithoutWorktree => ", without a Worktree",
        };
        let cycle = if self.app.shows_current_cycle() {
            ", in the current cycle"
        } else {
            ""
        };
        format!("{whose}{filter}{cycle} ")
    }
}

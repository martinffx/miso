//! What a Session is titled by, in a listing and live: its first User Turn's text, or, for a turn
//! that builds an Approved Plan, the plan's subject.

use std::path::Path;

use super::{ApprovedPlan, UserTurn};

impl UserTurn {
    /// The title of a Session this turn opens.
    pub fn title(&self) -> String {
        self.items
            .front()
            .and_then(|item| item.plan())
            .map_or_else(|| self.text(), ApprovedPlan::title)
    }
}

impl ApprovedPlan {
    /// The plan's first Markdown heading, else its file name.
    pub fn title(&self) -> String {
        first_heading(&self.markdown).map_or_else(
            || {
                Path::new(&self.path)
                    .file_name()
                    .map_or(self.path.as_str().into(), |name| name.to_string_lossy())
                    .into_owned()
            },
            str::to_owned,
        )
    }
}

/// The text of the first `#` heading outside a code fence.
// shortcut: underlined (Setext) headings are not read; parse the Markdown if plans use them.
fn first_heading(markdown: &str) -> Option<&str> {
    let mut fence = None;
    for line in markdown.lines() {
        // Four spaces or more make a code block.
        let text = line.trim_start_matches(' ');
        if line.len() - text.len() > 3 {
            continue;
        }
        let mark = ["```", "~~~"]
            .into_iter()
            .find(|mark| text.starts_with(mark));
        if let Some(open) = fence {
            if mark == Some(open) {
                fence = None;
            }
            continue;
        }
        if mark.is_some() {
            fence = mark;
            continue;
        }
        let rest = text.trim_start_matches('#');
        if !(1..=6).contains(&(text.len() - rest.len())) || !rest.starts_with([' ', '\t']) {
            continue;
        }
        // A closing run of `#` is not part of the heading.
        let heading = rest.trim();
        let unclosed = heading.trim_end_matches('#');
        let heading = if unclosed.is_empty() || unclosed.ends_with([' ', '\t']) {
            unclosed.trim_end()
        } else {
            heading
        };
        if !heading.is_empty() {
            return Some(heading);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(markdown: &str) -> String {
        ApprovedPlan {
            path: "/plans/draft.md".into(),
            markdown: markdown.into(),
            note: None,
        }
        .title()
    }

    #[test]
    fn a_plan_is_titled_by_its_first_heading() {
        for (markdown, expected) in [
            ("# Cache the listing\n\n## Steps", "Cache the listing"),
            ("Intro.\n\n  ## Cache it ##\n", "Cache it"),
            (
                "```sh\n# not this\n```\n~~~\n# nor this\n~~~\n# This",
                "This",
            ),
            ("#\n# Port to C#", "Port to C#"),
        ] {
            assert_eq!(title(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn a_plan_with_no_heading_is_titled_by_its_file_name() {
        for markdown in ["", "Steps.\n\n#hashtag\n\n    # code\n\n####### seven"] {
            assert_eq!(title(markdown), "draft.md", "{markdown:?}");
        }
    }
}

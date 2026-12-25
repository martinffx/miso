//! A query and a layout in; counts, lit cells and the Position out.

use super::*;
use crate::ui::views::transcript::search::Search;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// A find over one Session, in a view that follows its output unless a test moves it.
struct Finding {
    view: View,
    session: Session,
    position: Position,
    search: Search,
    query: &'static str,
}

impl Finding {
    fn new(query: &'static str, turns: Vec<Turn>) -> Self {
        Self {
            view: View::new(20),
            session: session_of(turns),
            position: Position::Latest,
            search: Search::default(),
            query,
        }
    }

    /// One frame's step; whether it chose a match.
    fn step(&mut self) -> bool {
        let props = self.view.props(&self.session);
        let layout = self.view.cache.lay_out(props);
        self.search.step(self.query, layout)
    }

    /// Steps until the search is finished, and says how many that took.
    #[track_caller]
    fn finish(&mut self) -> usize {
        for steps in 1..1000 {
            self.step();
            if self.search.finished() {
                return steps;
            }
        }
        panic!("the search never finished");
    }

    fn count(&self) -> (Option<usize>, usize) {
        (self.search.number(), self.search.total())
    }

    /// Brings the current match into view.
    fn reveal(&mut self) {
        let props = self.view.props(&self.session);
        let layout = self.view.cache.lay_out(props);
        self.position = self.search.reveal(layout, self.position, self.view.height);
    }

    /// The text under each highlight in view, and whether it is the current match's.
    fn lit(&mut self) -> Vec<(String, bool)> {
        let rows = self.view.rows(&self.session, self.position);
        let props = self.view.props(&self.session);
        let layout = self.view.cache.lay_out(props);
        self.search
            .highlighted(layout, self.position, self.view.width, self.view.height)
            .into_iter()
            .map(|(area, current)| {
                let row = &rows[usize::from(area.y)];
                let mut column = 0;
                let text = row
                    .graphemes(true)
                    .filter(|grapheme| {
                        let left = column;
                        column += grapheme.width();
                        left >= usize::from(area.left()) && left < usize::from(area.right())
                    })
                    .collect();
                (text, current)
            })
            .collect()
    }
}

fn lit(matches: &[(&str, bool)]) -> Vec<(String, bool)> {
    matches
        .iter()
        .map(|(text, current)| (text.to_string(), *current))
        .collect()
}

#[test]
fn a_match_crosses_a_soft_wrap_but_no_hard_break_or_entry_or_gutter() {
    let turns = || vec![answer("alpha beta\ngamma"), answer("delta")];
    let mut finding = Finding::new("ALPHA BETA", turns());
    finding.view.width = 10;

    finding.finish();

    assert_eq!(finding.count(), (Some(1), 1));
    assert_eq!(finding.lit(), lit(&[("alpha", true), ("beta", true)]));
    for query in ["beta gamma", "beta\ngamma", "gammadelta", "⏺", "", "absent"] {
        finding.query = query;
        finding.finish();
        assert_eq!(finding.count(), (None, 0), "query {query:?}");
        assert!(finding.lit().is_empty(), "query {query:?}");
    }
}

#[test]
fn wide_characters_and_folding_that_changes_length_light_whole_graphemes() {
    // ß folds to two characters and İ to two, the second a combining dot.
    let text = "日本 STRASSE Straße İx e\u{301}";
    for (query, expected) in [
        ("本", vec!["本"]),
        ("strasse", vec!["STRASSE", "Straße"]),
        ("straße", vec!["STRASSE", "Straße"]),
        // One match for ß, though it folds to two of the query.
        ("s", vec!["S", "S", "S", "S", "ß"]),
        ("i", vec!["İ"]),
        ("İX", vec!["İx"]),
        ("e", vec!["E", "e", "e\u{301}"]),
    ] {
        let mut finding = Finding::new(query, vec![answer(text)]);
        finding.finish();

        let found: Vec<String> = finding.lit().into_iter().map(|(text, _)| text).collect();
        assert_eq!(found, expected, "query {query:?}");
        assert_eq!(finding.search.total(), expected.len(), "query {query:?}");
    }
}

#[test]
fn matches_do_not_overlap() {
    let mut finding = Finding::new("aa", vec![answer("aaaaa")]);

    finding.finish();

    assert_eq!(finding.search.total(), 2);
}

#[test]
fn next_and_previous_wrap_around_from_the_newest_match() {
    let filler = numbered("filler", 30);
    let mut finding = Finding::new(
        "needle",
        vec![
            answer("needle one"),
            answer(&filler),
            answer("needle two and needle three"),
        ],
    );

    assert!(finding.step());
    assert!(finding.search.finished());
    assert_eq!(finding.count(), (Some(3), 3));
    assert_eq!(finding.lit(), lit(&[("needle", false), ("needle", true)]));
    // A later step chooses nothing again.
    assert!(!finding.step());

    finding.search.next();
    assert_eq!(finding.count(), (Some(1), 3));
    finding.reveal();
    assert_eq!(finding.lit(), lit(&[("needle", true)]));

    finding.search.previous();
    assert_eq!(finding.count(), (Some(3), 3));
    finding.search.previous();
    assert_eq!(finding.count(), (Some(2), 3));
    finding.reveal();
    assert_eq!(finding.lit(), lit(&[("needle", true), ("needle", false)]));
}

#[test]
fn streamed_text_updates_the_matches_and_keeps_the_current_one() {
    let mut finding = Finding::new(
        "needle",
        vec![assistant(TurnStatus::Streaming, vec![says("needle nee")])],
    );
    finding.finish();
    assert_eq!(finding.count(), (Some(1), 1));

    append_text(&mut finding.session, 0, 0, "dle");
    finding.finish();
    assert_eq!(finding.count(), (Some(1), 2));
    assert_eq!(finding.lit(), lit(&[("needle", true), ("needle", false)]));

    // Entries before it change, and it stays the same match.
    finding.search.next();
    push(&mut finding.session, answer("needle"));
    finding.finish();
    append_text(&mut finding.session, 0, 0, " needle");
    finding.finish();
    assert_eq!(finding.count(), (Some(2), 4));
}

#[test]
fn a_match_that_stops_matching_is_dropped() {
    let mut finding = Finding::new(
        "needle",
        vec![assistant(TurnStatus::Streaming, vec![says("a needle")])],
    );
    finding.finish();

    edit_items(&mut finding.session, 0, |items| {
        items[0] = Arc::new(says("a thread"));
    });
    finding.finish();

    assert_eq!(finding.count(), (None, 0));
    assert!(finding.lit().is_empty());
}

#[test]
fn verbosity_theme_and_width_update_the_matches() {
    let items = vec![call(
        "read",
        "a.rs",
        ToolItemStatus::Completed,
        "hidden needle",
    )];
    let mut finding = Finding::new(
        "needle",
        vec![answer("needle"), assistant(TurnStatus::Finalized, items)],
    );
    finding.finish();
    assert_eq!(finding.count(), (Some(1), 1));

    finding.view.verbosity = Verbosity::Verbose;
    finding.finish();
    // The current match is still the answer's.
    assert_eq!(finding.count(), (Some(1), 2));

    finding.view.width = 12;
    finding.view.theme.accent = ratatui::style::Color::Red;
    finding.finish();
    assert_eq!(finding.count(), (Some(1), 2));

    finding.view.verbosity = Verbosity::Quiet;
    finding.finish();
    assert_eq!(finding.count(), (Some(1), 1));
}

#[test]
fn a_long_session_is_searched_a_bounded_amount_a_step() {
    // 200 entries of 1 KiB, far more than one step reads.
    let text = format!("needle {}", "x".repeat(1024));
    let turns = (0..200).map(|_| answer(&text)).collect();
    let mut finding = Finding::new("needle", turns);

    // The newest match is chosen before the older text is read.
    assert!(finding.step());
    assert!(!finding.search.finished());
    let first = finding.search.total();
    assert!(first < 20, "{first} entries read in one step");

    assert!(finding.finish() >= 10);
    assert_eq!(finding.count(), (Some(200), 200));

    // Another width is the same text, so nothing is searched again.
    finding.view.width = 40;
    finding.step();
    assert!(finding.search.finished());
    assert_eq!(finding.count(), (Some(200), 200));
}

#[test]
fn one_huge_line_is_searched_across_steps_and_their_seams() {
    let text = "abc".repeat(30_000);
    let mut finding = Finding::new("CAB", vec![answer(&text)]);

    finding.step();
    assert!(!finding.search.finished());
    assert!(finding.search.total() < 6000);

    assert!(finding.finish() >= 4);
    assert_eq!(finding.search.total(), 29_999);

    // What streams in is all that is read.
    append_text(&mut finding.session, 0, 0, "abc");
    finding.step();
    assert!(finding.search.finished());
    assert_eq!(finding.search.total(), 30_000);
}

#[test]
fn an_unfinished_search_does_not_wrap() {
    let text = format!("needle {}", "x".repeat(20 * 1024));
    let mut finding = Finding::new("needle", vec![answer(&text), answer("needle")]);
    finding.step();
    assert_eq!(finding.search.total(), 2);
    assert!(!finding.search.finished());

    // Past the newest is the oldest, which an older entry may yet hold.
    finding.search.next();
    finding.search.previous();
    finding.search.previous();

    finding.finish();
    assert_eq!(finding.count(), (Some(1), 2));
}

#[test]
fn a_query_past_the_limit_matches_nothing() {
    let text = "a".repeat(5000);
    let mut finding = Finding::new(text.clone().leak(), vec![answer(&text)]);

    finding.finish();

    assert_eq!(finding.count(), (None, 0));
}

#[test]
fn text_that_changes_after_a_step_keeps_the_matches_it_still_holds() {
    let mut finding = Finding::new(
        "needle",
        vec![assistant(TurnStatus::Streaming, vec![says("a needle")])],
    );
    finding.finish();

    // Streamed text lands between the frame's step and its draw.
    append_text(&mut finding.session, 0, 0, " and more");
    assert_eq!(finding.lit(), lit(&[("needle", true)]));

    edit_items(&mut finding.session, 0, |items| {
        items[0] = Arc::new(says("a thread and more"));
    });
    assert!(finding.lit().is_empty());
}

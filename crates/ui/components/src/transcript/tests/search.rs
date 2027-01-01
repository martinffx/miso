//! A query and a layout in; counts, lit cells and the Position out.

use super::*;
use crate::transcript::search::Search;
use miso_core::find::{Found, Pattern, Query, TurnMatches};
use miso_core::types::{
    ApprovedPlan, DelegatedMessageStatus, DelegatedMessageTurn, MessageContent, ReasoningItem,
};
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
        self.search.step(self.query, layout, self.view.width)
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
fn find_counts_only_drawn_parts_of_a_work_group_and_its_calls() {
    let mut finding = Finding::new(
        "needle",
        vec![assistant(
            TurnStatus::Finalized,
            vec![call(
                "read",
                "needle.rs",
                ToolItemStatus::Completed,
                "needle output",
            )],
        )],
    );
    finding.view.verbosity = Verbosity::Quiet;
    finding.finish();
    assert_eq!(finding.count(), (None, 0));
    let group = finding.view.open(&finding.session, 0);
    finding.finish();
    assert_eq!(finding.count(), (Some(1), 1));
    finding.view.open(&finding.session, 1);
    finding.finish();
    // The path is in the header, and the output matches too.
    assert_eq!(finding.search.total(), 2);
    Arc::make_mut(&mut finding.view.opened).remove(&group);
    finding.finish();
    assert_eq!(finding.count(), (None, 0));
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
fn two_hits_inside_one_grapheme_are_one_match() {
    let family = "\u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F466}";
    let mut finding = Finding::new("\u{1F469}", vec![answer(family)]);

    finding.finish();

    assert_eq!(finding.search.total(), 1);
}

#[test]
fn a_match_over_a_step_seam_does_not_overlap_the_next() {
    let text = "a".repeat(40_000);
    let mut finding = Finding::new("aaa", vec![answer(&text)]);

    finding.finish();

    assert_eq!(finding.search.total(), 13_333);
}

#[test]
fn a_match_that_starts_with_a_wrapped_space_shows_its_word() {
    let filler = numbered("filler", 30);
    // The space is dropped at the wrap, so the match starts a row above its word.
    let text = format!("{filler}\n{} needle\n{filler}", "c".repeat(34));
    let mut finding = Finding::new(" needle", vec![answer(&text)]);
    finding.view.width = 38;
    finding.finish();
    // From the top, so that the match is below the view.
    let props = finding.view.props(&finding.session);
    let layout = finding.view.cache.lay_out(props);
    finding.position = layout.hold(Position::Latest, finding.view.height, isize::MIN / 2);

    finding.reveal();

    let lit = finding.lit();
    assert!(lit.iter().any(|(text, _)| text == "needle"), "{lit:?}");
}

#[test]
fn a_match_in_a_row_of_ligatures_that_the_edge_cuts_is_not_counted() {
    // A lam-alef pair is one cell to a string's width, and two to its graphemes'.
    let command = format!("grep {}needle", "\u{633}\u{644}\u{627}\u{645} ".repeat(12));
    for width in 68..=73 {
        let item = Item::Tool(ToolItem::fixture(
            "shell",
            format!(r#"{{"command":"{command}"}}"#),
            ToolItemStatus::Running,
            None,
        ));
        let items = vec![item];
        let mut finding = Finding::new("needle", vec![assistant(TurnStatus::Finalized, items)]);
        finding.view.width = width;

        finding.finish();

        let total = finding.search.total();
        assert_eq!(
            finding.lit().is_empty(),
            total == 0,
            "width {width}: {total}"
        );
    }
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

    // Its entry grows after it and a newer entry comes, and it stays the same match.
    finding.search.next();
    push(&mut finding.session, answer("needle"));
    finding.finish();
    append_text(&mut finding.session, 0, 0, " needle");
    finding.finish();
    assert_eq!(finding.count(), (Some(2), 4));
}

/// Rewrites the first item of the first turn, keeping its id and so the entry's key.
fn replace(session: &mut Session, from: &str, to: &str) {
    edit_items(session, 0, |items| {
        let json = serde_json::to_string(&*items[0]).unwrap().replace(from, to);
        items[0] = Arc::new(serde_json::from_str(&json).unwrap());
    });
}

#[test]
fn a_match_that_stops_matching_is_dropped() {
    let mut finding = Finding::new(
        "needle",
        vec![assistant(TurnStatus::Streaming, vec![says("a needle")])],
    );
    finding.finish();

    replace(&mut finding.session, "a needle", "a thread");
    finding.finish();

    assert_eq!(finding.count(), (None, 0));
    assert!(finding.lit().is_empty());
}

#[test]
fn a_current_match_whose_entry_goes_gives_way_to_the_newest() {
    let mut finding = Finding::new("needle", vec![answer("needle"), answer("needle")]);
    finding.finish();
    assert_eq!(finding.count(), (Some(2), 2));

    finding.session.turns_mut_for_test().pop();

    assert!(finding.step());
    assert_eq!(finding.count(), (Some(1), 1));
}

#[test]
fn matches_stay_lit_and_revealed_when_entries_are_added_above_them() {
    let mut finding = Finding::new("needle", vec![answer("needle")]);
    finding.finish();

    // Drawn before the next step.
    surround(
        &mut finding.session,
        answer("earlier"),
        answer(&"later\n\n".repeat(30)),
    );
    finding.reveal();

    assert_eq!(finding.lit(), lit(&[("needle", true)]));
    assert_eq!(finding.count(), (Some(1), 1));
}

#[test]
fn a_change_before_the_end_of_an_entry_is_searched_again() {
    let text = format!("thread{}", " x".repeat(100));
    let mut finding = Finding::new(
        "needle",
        vec![assistant(TurnStatus::Streaming, vec![says(&text)])],
    );
    finding.finish();
    assert_eq!(finding.count(), (None, 0));

    // The same entry, one word of its first line replaced.
    replace(&mut finding.session, "thread", "needle");
    finding.finish();

    assert_eq!(finding.count(), (Some(1), 1));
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

    finding.view.verbosity = Verbosity::Normal;
    finding.finish();
    assert_eq!(finding.count(), (Some(1), 1));
}

#[test]
fn text_cut_off_at_the_edge_is_not_found() {
    // A card header and a banner line are one row each, cut at the view's right edge.
    let path = format!("{}/needle.rs", "d".repeat(40));
    let items = vec![call("read", &path, ToolItemStatus::Completed, "ok")];
    let mut finding = Finding::new(
        "needle",
        vec![answer("needle"), assistant(TurnStatus::Finalized, items)],
    );
    let cwd = format!("cwd: /{}/needle", "d".repeat(50));
    finding.view.cache.set_banner(vec![Line::from(cwd)]);

    // Wider, and then narrow again.
    for (width, total) in [(30, 1), (80, 3), (30, 1)] {
        finding.view.width = width;
        finding.finish();
        assert_eq!(finding.search.total(), total, "width {width}");
    }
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
fn a_step_waits_for_text_not_yet_searched() {
    let text = format!("needle {}", "x".repeat(20 * 1024));
    let mut finding = Finding::new("needle", vec![answer(&text), answer("needle")]);
    finding.step();
    assert!(!finding.search.finished());
    assert_eq!(finding.count(), (Some(2), 2));

    // Past the newest is the oldest, and the older entry may hold more than was found.
    finding.search.next();
    assert_eq!(finding.count(), (Some(2), 2), "past the newest");
    finding.search.previous();
    assert_eq!(finding.count(), (Some(2), 2), "into the older entry");

    finding.finish();
    finding.search.previous();
    assert_eq!(finding.count(), (Some(1), 2));
}

#[test]
fn a_step_waits_for_an_entry_with_nothing_found_yet() {
    let text = format!("{} needle", "x".repeat(20 * 1024));
    let mut finding = Finding::new("needle", vec![answer(&text), answer("needle needle")]);
    finding.step();
    assert!(!finding.search.finished());
    assert_eq!(finding.count(), (Some(2), 2));

    finding.search.previous();
    assert_eq!(finding.count(), (Some(1), 2));
    finding.search.previous();
    assert_eq!(finding.count(), (Some(1), 2), "into the older entry");

    finding.finish();
    finding.search.previous();
    assert_eq!(finding.count(), (Some(1), 3));
}

#[test]
fn a_step_waits_for_the_rest_of_the_current_entry() {
    let text = format!("a needle{} needle", "x".repeat(20 * 1024));
    let mut finding = Finding::new(
        "needle",
        vec![
            assistant(TurnStatus::Streaming, vec![says(&text)]),
            answer("needle"),
        ],
    );
    finding.finish();
    finding.search.previous();
    finding.search.previous();
    assert_eq!(finding.count(), (Some(1), 3));

    // It changes before its first match, so it is read again, a step at a time.
    replace(&mut finding.session, "a needle", "b needle");
    finding.step();
    finding.search.next();
    assert_eq!(finding.count(), (Some(1), 2), "past what is read");

    finding.finish();
    finding.search.next();
    assert_eq!(finding.count(), (Some(2), 3));
}

#[test]
fn once_all_is_searched_a_step_goes_round_through_the_current_match() {
    // The only match, and then the only entry with any.
    for (text, total) in [("needle", 1), ("needle needle", 2)] {
        let mut finding = Finding::new("needle", vec![answer("thread"), answer(text), answer("x")]);
        finding.finish();

        for _ in 0..total {
            finding.search.next();
        }
        assert_eq!(finding.count(), (Some(total), total), "next, {text}");
        finding.search.next();
        assert_eq!(finding.count(), (Some(1), total), "next, {text}");
        finding.search.previous();
        assert_eq!(finding.count(), (Some(total), total), "previous, {text}");
    }
}

#[test]
fn a_query_past_the_limit_matches_nothing() {
    let text = "a".repeat(1025);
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

    replace(&mut finding.session, "a needle", "a thread");
    assert!(finding.lit().is_empty(), "{:?}", finding.lit());
}

#[test]
fn a_width_that_redraws_a_table_keeps_the_current_match_on_its_line() {
    let source = "| Name | Owner |\n|---|---|\n| alpha | ann |\n| beta | bob |\n\nthe name below";
    let mut finding = Finding::new("name", vec![answer(source)]);
    finding.finish();
    // The header, and the prose under the table.
    assert_eq!(finding.count(), (Some(2), 2));

    // Records repeat the header as a label on each row.
    finding.view.width = 14;
    finding.finish();

    assert_eq!(finding.count(), (Some(3), 3));
}

/// An external agent's completed activity, as a Session Log holds it.
fn external(call_id: &str, title: &str, output: &str) -> Item {
    let activity = serde_json::json!({
        "id": uuid::Uuid::new_v4(),
        "call_id": call_id,
        "title": title,
        "status": "Completed",
        "output": output,
    });
    Item::External(serde_json::from_value(activity).unwrap())
}

/// The Daemon's Find counts a Session's stored text, so where all that is drawn once, the two
/// agree.
#[test]
fn counts_every_kind_of_item_as_the_daemons_find_does() {
    let tool = |name: &str, input: &str, output: miso_core::tool::ToolResult| {
        let status = ToolItemStatus::Completed;
        Item::Tool(ToolItem::fixture(name, input, status, Some(output)))
    };
    let done = |output: &str| fixture_tool_result(ToolItemStatus::Completed, output.into());
    let plan = ApprovedPlan {
        path: "plan.md".into(),
        markdown: "Find the Needle".into(),
        note: None,
    };
    let approved = miso_core::tool::ToolResult::Completed {
        output: plan.into_output(),
    };
    let message = DelegatedMessageTurn::for_test(
        MessageContent::Text("needle".into()),
        DelegatedMessageStatus::NotDelivered {
            reason: "no needle".into(),
        },
    );
    let turns = vec![
        user("Needle needle"),
        assistant(
            TurnStatus::Finalized,
            vec![
                Item::Reasoning(ReasoningItem::new("needle", ReasoningItemStatus::Completed)),
                says("a needle, "),
                says("and a needle"),
                tool("shell", r#"{"command":"echo needle"}"#, done("")),
                tool("probe", "{}", done("needle needle")),
                tool("plan", "{}", approved),
                // Its title and output count, not the agent's id for the call.
                external("needle call", "Read the needle", "a needle"),
            ],
        ),
        result("needle", ResultDeliveryState::Accepted),
        Turn::DelegatedMessage(message),
    ];
    let query = Query::try_from("needle".to_owned()).unwrap();
    let pattern = Pattern::new(&query);
    let stored: Vec<TurnMatches> = turns
        .iter()
        .map(|turn| TurnMatches::of(turn, &pattern))
        .collect();
    let daemon = Found::of(stored.iter().map(|turn| (turn.id(), turn)));
    let mut finding = Finding::new("needle", turns);
    finding.view.verbosity = Verbosity::Verbose;
    finding.finish();

    assert_eq!((finding.count().1, daemon.total), (14, 14));
}

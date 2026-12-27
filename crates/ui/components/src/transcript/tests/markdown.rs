//! Answers drawn as Markdown.

use super::*;
use crate::transcript::search::Search;

#[test]
fn an_answer_is_formatted_under_the_answer_gutter() {
    let source = "**bold** and `code`\n\n- one\n- two";
    let session = session_of(vec![answer(source)]);
    for session in [session.clone(), child(vec![answer(source)])] {
        let mut view = View::new(u16::MAX);
        let rows = view.all(&session);

        assert_eq!(
            rows[rows.len() - 4..],
            ["⏺ bold and code", "", "  • one", "  • two"],
            "{rows:?}"
        );
    }
}

#[test]
fn scrollback_draws_the_answer_as_typed() {
    let session = session_of(vec![answer("**bold**\n\n- one")]);
    let scrollback = render_session_cached(
        &session,
        RenderContext {
            theme: &default_theme(),
            width: 60,
            thinking_tick: 0,
            verbosity: Verbosity::Quiet,
        },
        &tool_progress_output(&session, None),
        true,
        &mut TurnRenderCache::default(),
    );

    assert_eq!(
        text(&scrollback.range(0..scrollback.len())),
        ["⏺ **bold**", "", "  - one"]
    );
}

#[test]
fn an_answer_that_draws_nothing_leaves_no_gutter_or_gap() {
    for status in [TurnStatus::Finalized, TurnStatus::Streaming] {
        let session = session_of(vec![
            user("go"),
            assistant(status, vec![says("<!-- only a note -->")]),
            user("again"),
        ]);
        let mut view = View::new(u16::MAX);

        assert_eq!(view.all(&session), ["> go", "", "> again"], "{status:?}");
    }
}

#[test]
fn find_matches_a_list_number_as_drawn() {
    // Both items are typed `1.`; the second is drawn as 2.
    let session = session_of(vec![answer("1. apple\n1. pear")]);
    let mut view = View::new(10);
    let props = view.props(&session);
    let layout = view.cache.lay_out(props);
    let mut search = Search::default();

    search.step("2. pear", layout, view.width);

    assert!(search.finished());
    assert_eq!(search.total(), 1);
}

#[test]
fn an_unchanged_answer_is_not_laid_out_again() {
    let mut session = session_of(vec![
        answer("**finished**"),
        assistant(TurnStatus::Streaming, vec![says("- open")]),
    ]);
    let mut view = View::new(10);
    let first = layouts(&mut view, &session);

    append_text(&mut session, 1, 0, "\n- more");
    let second = layouts(&mut view, &session);

    assert!(Arc::ptr_eq(&first[0], &second[0]));
    assert!(!Arc::ptr_eq(&first[1], &second[1]));
    assert_eq!(view.all(&session)[2..], ["⏺ • open", "  • more"]);
}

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

const THOUGHT: &str = "**Planning the response.** <!-- --> ...\n- `read` it";

fn thought(status: ReasoningItemStatus) -> Session {
    let turn = match status {
        ReasoningItemStatus::Running => TurnStatus::Streaming,
        _ => TurnStatus::Finalized,
    };
    session_of(vec![assistant(
        turn,
        vec![Item::Reasoning(ReasoningItem::new(THOUGHT, status))],
    )])
}

#[test]
fn a_thought_draws_without_inline_markers_in_its_own_colour() {
    for (status, marker) in [
        (ReasoningItemStatus::Running, "⏺"),
        (ReasoningItemStatus::Completed, "+"),
    ] {
        let session = thought(status);
        let mut view = View::new(u16::MAX);
        let props = view.props(&session);
        let rows = view.cache.lay_out(props).rows(Position::Latest, u16::MAX);

        assert_eq!(
            text(&rows),
            [
                format!("{marker} Thought: Planning the response.  ..."),
                "- read it".to_string()
            ]
        );
        for span in rows.iter().flat_map(|row| &row.spans) {
            assert_eq!(span.style, view.theme.thinking_accent, "{span:?}");
        }
    }
}

#[test]
fn scrollback_draws_the_thought_as_typed() {
    let session = thought(ReasoningItemStatus::Completed);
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
        [
            "+ Thought: **Planning the response.** <!-- --> ...",
            "- `read` it"
        ]
    );
}

#[test]
fn a_thought_that_is_only_a_comment_draws_as_an_empty_one() {
    for text in ["<!-- x -->", "<!-- still open"] {
        let thought = |turn, status| {
            let item = Item::Reasoning(ReasoningItem::new(text, status));
            session_of(vec![user("go"), assistant(turn, vec![item])])
        };
        let running = thought(TurnStatus::Streaming, ReasoningItemStatus::Running);
        let completed = thought(TurnStatus::Finalized, ReasoningItemStatus::Completed);
        let mut view = View::new(u16::MAX);

        assert_eq!(
            view.all(&running),
            ["> go", "", "⏺ thinking..."],
            "{text:?}"
        );
        assert_eq!(view.all(&completed), ["> go"], "{text:?}");
    }
}

#[test]
fn a_streaming_answer_draws_as_a_fresh_one_at_every_prefix() {
    let answer = "Some **prose** first.\n\n```rust\nfn a() {\n    \"one\" /* two\n */\n}\n```\n\n\
                  - then `more`\n\n```python\ndef b():\n    return 2\n```\nDone.";
    let mut session = session_of(vec![assistant(TurnStatus::Streaming, vec![says("")])]);
    let mut cached = View::new(u16::MAX);
    cached.theme = crate::theme::catppuccin_theme();
    for piece in answer.split_inclusive(|_| true) {
        append_text(&mut session, 0, 0, piece);
        let mut fresh = View::new(u16::MAX);
        fresh.theme = cached.theme.clone();

        assert_eq!(styled(&mut cached, &session), styled(&mut fresh, &session));
    }
}

#[test]
fn a_theme_change_recolours_code() {
    let session = session_of(vec![answer("```rust\nfn a() {}\n```")]);
    let mut view = View::new(u16::MAX);
    let first = styled(&mut view, &session);

    view.theme = crate::theme::dracula_theme();
    let recoloured = styled(&mut view, &session);

    let mut fresh = View::new(u16::MAX);
    fresh.theme = view.theme.clone();
    assert_eq!(recoloured, styled(&mut fresh, &session));
    assert_ne!(recoloured, first);
}

/// Every row with its styles.
fn styled(view: &mut View, session: &Session) -> Vec<Line<'static>> {
    let props = view.props(session);
    view.cache.lay_out(props).rows(Position::Latest, u16::MAX)
}

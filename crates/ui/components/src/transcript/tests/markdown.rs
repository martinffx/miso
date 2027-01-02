//! Answers drawn as Markdown.

use super::*;
use crate::transcript::search::Search;
use crate::transcript::selection::{Selection, SelectionUnit};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Paragraph, Widget};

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
fn the_block_renderer_draws_the_answer_as_typed() {
    let session = session_of(vec![answer("**bold**\n\n- one")]);
    let rendered = render_session_cached(
        &(&session).into(),
        RenderContext {
            theme: &default_theme(),
            width: 60,
            thinking_tick: 0,
            verbosity: Verbosity::Quiet,
            last_queued: None,
        },
        &tool_progress_output(&(&session).into(), None),
        true,
        &mut TurnRenderCache::default(),
    );

    assert_eq!(
        text(&rendered.range(0..rendered.len())),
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
fn the_block_renderer_draws_the_thought_as_typed() {
    let session = thought(ReasoningItemStatus::Completed);
    let rendered = render_session_cached(
        &(&session).into(),
        RenderContext {
            theme: &default_theme(),
            width: 60,
            thinking_tick: 0,
            verbosity: Verbosity::Quiet,
            last_queued: None,
        },
        &tool_progress_output(&(&session).into(), None),
        true,
        &mut TurnRenderCache::default(),
    );

    assert_eq!(
        text(&rendered.range(0..rendered.len())),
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

#[test]
fn a_childs_long_error_wraps_to_the_view() {
    let error = "request failed: the upstream provider closed the connection before the \
                 response finished streaming\nretry-after-a-very-long-unbroken-token-of-text 日本語";
    let mut session = child(Vec::new());
    session
        .live_mut()
        .set_error(AgentError::Other(error.into()));
    for width in [20, 33, 80] {
        let mut view = View::new(u16::MAX);
        view.width = width;
        let rows = styled(&mut view, &session);

        assert_fits(&rows, width);
        let drawn = squash(&text(&rows).concat());
        assert!(drawn.ends_with(&squash(error)), "width {width}: {drawn}");
    }

    session
        .live_mut()
        .set_error(AgentError::Other(String::new()));
    View::new(u16::MAX).all(&session);
}

const LONG_CELL: &str = "a-cell-with-an-unbroken-run-of-text then plenty of ordinary words 日本語 🎉 \
                         that cannot all fit on one row of a narrow view";

/// Every construct that could run past the edge. It has no `>` of its own, as a quote's bar is
/// drawn on every row it wraps to.
fn wide_answer() -> String {
    let word = "abcdefghij".repeat(15);
    let prose = "plain words that go on and on ".repeat(8);
    format!(
        "# A heading that is much longer than any of the narrow views it is drawn in {word}\n\n\
         {word}\n\n\
         {prose}\n\n\
         Before `an inline code span that is long {word}` after.\n\n\
         [a link with a long label](https://example.com/{word}/{word}?query={word})\n\n\
         - outer item {prose}\n  - nested item {word}\n    1. deeper still {prose}\n\n\
         > quoted {prose}\n> > twice quoted {word}\n> - quoted item {prose}\n\n\
         ```rust\nfn main() {{ let {word} = \"{prose}\"; }} // 日本語 {word}\n```\n\n\
         ```nosuchlanguage\n    indented {word} {prose}\n```\n\n\
         日本語の長い文章は空白なしで続きます{jp}\n\n\
         🎉🚀✨ {emoji} 👨‍👩‍👧 family",
        jp = "日本語".repeat(30),
        emoji = "🎉".repeat(60),
    )
}

#[test]
fn a_wide_answer_wraps_at_every_width_and_loses_no_text() {
    let prose = session_of(vec![answer(&wide_answer())]);
    let table = format!("| Key | Notes |\n|---|---|\n| one | {LONG_CELL} |");
    let with_table = session_of(vec![answer(&format!("{}\n\n{table}", wide_answer()))]);
    let drawn = |session: &Session, width: u16| {
        let mut view = View::new(u16::MAX);
        view.width = width;
        let rows = styled(&mut view, session);
        assert_fits(&rows, width);
        squash(&text(&rows).concat()).replace('>', "")
    };

    let unwrapped = drawn(&prose, 2000);
    let word = "abcdefghij".repeat(15);
    assert_eq!(unwrapped.matches(&word).count(), 11, "{unwrapped}");

    for width in [20, 33, 80, 120] {
        assert_eq!(drawn(&prose, width), unwrapped, "width {width}");

        // A table's columns interleave, so its cell is looked for in order.
        let all = drawn(&with_table, width);
        let after = all.strip_prefix(&unwrapped).expect("the prose comes first");
        let mut rest = after.chars();
        for wanted in squash(LONG_CELL).chars() {
            assert!(
                rest.any(|ch| ch == wanted),
                "width {width}: {wanted:?} is missing from the table in {all}"
            );
        }
    }
}

fn assert_fits(rows: &[Line<'static>], width: u16) {
    for row in rows {
        assert!(row.width() <= usize::from(width), "width {width}: {row}");
    }
}

/// `text` without its white space, which wrapping moves.
fn squash(text: &str) -> String {
    text.split_whitespace().collect()
}

/// What the terminal holds after drawing `answer(source)`, without white space, as a wide character
/// leaves a blank cell behind it.
fn on_screen(source: &str) -> String {
    let session = session_of(vec![answer(source)]);
    let mut view = View::new(u16::MAX);
    view.width = 200;
    let rows = styled(&mut view, &session);
    let area = Rect::new(0, 0, view.width, u16::try_from(rows.len()).unwrap());
    let mut buffer = Buffer::empty(area);
    Paragraph::new(rows).render(area, &mut buffer);
    squash(
        &buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>(),
    )
}

#[test]
fn a_mark_in_another_style_than_its_letter_is_drawn() {
    for (source, expected) in [
        ("**e**\u{301} x", "e\u{301}x"),
        ("**क**\u{941} x", "क\u{941}x"),
        ("| a |\n|---|\n| **e**\u{301}x |", "e\u{301}x"),
        // A variation selector and a joiner are lost in the same way.
        ("`☺`\u{fe0f} x", "☺\u{fe0f}x"),
        ("`👩`\u{200d}👧 x", "👩\u{200d}👧x"),
    ] {
        let drawn = on_screen(source);

        assert!(drawn.contains(expected), "{source:?}: {drawn:?}");
    }
}

#[test]
fn an_answer_shows_and_copies_no_control_character() {
    // A title change, a colour, and bare control characters of both ranges.
    let bad = "\u{1b}]0;t\u{7}\u{1b}[31m\u{1}\u{9b}";
    let source = format!(
        "prose {bad}end `inline {bad}code`\n\n```text\nfence {bad}end\n```\n\n\
         <div>\nhtml {bad}end\n</div>\n\n| a |\n|---|\n| cell {bad}end |\n"
    );
    let assert_clean = |view: &mut View, session: &Session| {
        let clean = |text: &str| !text.chars().any(|c| c.is_control() && c != '\n');
        let props = view.props(session);
        let rows = view.cache.lay_out(props).rows(Position::Latest, u16::MAX);
        for row in &rows {
            assert!(clean(&row.to_string()), "{row:?}");
        }
        let pinned = view.props(session);
        let (top, height) = (Position::Latest, u16::MAX);
        let unit = SelectionUnit::Character;
        let selection = Selection::start(&mut view.cache, pinned, top, height, (0, 0), unit);
        let mut selection = selection?;
        let last = (rows.len() as u16 - 1, view.width - 1);
        selection.extend(&mut view.cache, top, height, last);
        let copied = selection.copied(&mut view.cache)?;
        assert!(clean(&copied.text), "{copied:?}");
        assert!(copied.markdown.as_deref().is_none_or(clean), "{copied:?}");
        Some(copied)
    };

    let session = session_of(vec![answer(&source)]);
    let copied = assert_clean(&mut View::new(u16::MAX), &session).expect("a copy");
    let markdown = copied.markdown.expect("Markdown");
    for word in ["prose", "inline", "fence", "html", "cell"] {
        assert!(copied.text.contains(word), "{word}: {}", copied.text);
        assert!(markdown.contains(word), "{word}: {markdown}");
    }

    let chars: Vec<char> = source.chars().collect();
    for length in [1, 3, 7] {
        let mut session = session_of(vec![assistant(TurnStatus::Streaming, vec![says("")])]);
        let mut view = View::new(u16::MAX);
        for piece in chars.chunks(length) {
            append_text(&mut session, 0, 0, &piece.iter().collect::<String>());
            assert_clean(&mut view, &session);
        }
    }
}

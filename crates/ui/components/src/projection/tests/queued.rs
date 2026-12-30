//! A `>` per message, and the hint under the last queued one.

use super::*;
use crate::markdown::copy::plain_text;
use crate::transcript::cache::{TranscriptCache, TranscriptProps};
use crate::transcript::text::TextLayout;

const KEY: Option<&str> = Some("ctrl+enter");
const SEND_NOW: &str = "⎿  Queued · ctrl+enter to send now";

fn session(turns: Vec<Turn>) -> Session {
    let mut session = Session::default();
    for turn in turns {
        session.turns_mut_for_test().push(turn);
    }
    session
}

fn queued(text: &str, status: UserTurnStatus) -> Turn {
    user_turn_with_items(Uuid::new_v4(), &[text], status)
}

fn replying() -> Turn {
    assistant_turn(TurnStatus::Streaming, &["on it"])
}

fn render(session: &Session, key: Option<&str>, cache: &mut TurnRenderCache) -> RenderedSession {
    let theme = default_theme();
    let key = key.map(std::sync::Arc::from);
    let last_queued = LastQueued::of(session, key.as_ref());
    let ctx = RenderContext {
        theme: &theme,
        width: 60,
        thinking_tick: 0,
        verbosity: Verbosity::Normal,
        last_queued: last_queued.as_ref(),
    };
    render_session_cached(session, ctx, &HashMap::new(), false, cache)
}

fn text(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line.to_string().trim_end().to_string())
        .collect()
}

fn rows(session: &Session, key: Option<&str>) -> Vec<String> {
    text(&render(session, key, &mut TurnRenderCache::default()).to_vec())
}

fn hints(rows: &[String]) -> Vec<&str> {
    rows.iter()
        .filter(|row| row.starts_with('⎿'))
        .map(String::as_str)
        .collect()
}

#[test]
fn messages_sent_in_a_row_each_start_with_a_marker_queued_or_sent() {
    for status in [UserTurnStatus::Ready, UserTurnStatus::Done] {
        let turn = user_turn_with_items(Uuid::new_v4(), &["one", "two", "three"], status);

        let mut rows = rows(&session(vec![turn]), None);
        rows.truncate(5);

        assert_eq!(rows, ["> one", "", "> two", "", "> three"], "{status:?}");
    }
}

#[test]
fn a_message_of_several_lines_draws_one_marker_and_an_empty_one_none() {
    let turn = user_turn_with_items(
        Uuid::new_v4(),
        &["first\nsecond", "", "third"],
        UserTurnStatus::Done,
    );

    assert_eq!(
        rows(&session(vec![turn]), None),
        ["> first", "  second", "", "> third"]
    );
}

#[test]
fn each_queued_state_says_how_the_message_waits() {
    for (status, active, key, hint) in [
        (UserTurnStatus::Ready, true, KEY, SEND_NOW),
        (
            UserTurnStatus::Ready,
            true,
            Some("f5"),
            "⎿  Queued · f5 to send now",
        ),
        (UserTurnStatus::Ready, true, None, "⎿  Queued"),
        (UserTurnStatus::Ready, false, KEY, "⎿  Queued"),
        (UserTurnStatus::Pending, true, KEY, "⎿  Queued"),
        (UserTurnStatus::Submitting, false, KEY, "⎿  Sending…"),
    ] {
        let mut turns = Vec::new();
        if active {
            turns.push(replying());
        }
        turns.push(queued("ship", status));

        let rows = rows(&session(turns), key);

        assert_eq!(hints(&rows), [hint], "{status:?} {active} {key:?}");
        let at = rows.iter().position(|row| row == "> ship").unwrap();
        assert_eq!(rows[at + 1], hint, "directly under the message");
    }
}

#[test]
fn the_hint_names_no_key_while_another_message_loads() {
    let session = session(vec![
        replying(),
        queued("ship", UserTurnStatus::Ready),
        queued("read @a.rs", UserTurnStatus::Materializing),
    ]);

    assert_eq!(hints(&rows(&session, KEY)), ["⎿  Queued"]);
}

#[test]
fn a_subagents_view_only_says_queued() {
    let mut child = miso_core::test_support::child_with_outcome(&Session::default(), "scout", None);
    child.turns_mut_for_test().push(replying());
    child
        .turns_mut_for_test()
        .push(queued("ship", UserTurnStatus::Ready));

    assert_eq!(hints(&rows(&child, KEY)), ["⎿  Queued"]);
}

#[test]
fn only_the_last_queued_message_has_the_hint() {
    let session = session(vec![
        replying(),
        queued("one", UserTurnStatus::Ready),
        queued("two", UserTurnStatus::Ready),
    ]);

    let rows = rows(&session, KEY);

    assert_eq!(hints(&rows), [SEND_NOW]);
    assert_eq!(
        rows[rows.len() - 2..],
        ["> two".to_string(), SEND_NOW.into()]
    );
}

#[test]
fn the_hint_goes_once_the_model_takes_the_message() {
    let session = session(vec![replying(), queued("ship", UserTurnStatus::Done)]);

    assert_eq!(hints(&rows(&session, KEY)), Vec::<&str>::new());
}

#[test]
fn the_hint_is_muted_and_not_part_of_the_messages_background() {
    let session = session(vec![replying(), queued("ship", UserTurnStatus::Ready)]);
    let theme = default_theme();

    let lines = render(&session, KEY, &mut TurnRenderCache::default()).to_vec();
    let hint = lines.last().unwrap();

    assert_eq!(hint.spans[0].style, theme.muted);
    assert_eq!(hint.style.bg, None);
}

#[test]
fn a_cached_turn_redraws_when_what_its_hint_depends_on_changes() {
    let turn = queued("ship", UserTurnStatus::Ready);
    let mut idle = Session::default();
    idle.turns_mut_for_test().push(turn);
    let mut active = idle.clone();
    active.turns_mut_for_test().push(replying());
    let mut cache = TurnRenderCache::default();
    let mut hint =
        |session: &Session, key| hints(&text(&render(session, key, &mut cache).to_vec())).join("");

    assert_eq!(hint(&idle, KEY), "⎿  Queued");
    assert_eq!(hint(&active, KEY), SEND_NOW);
    assert_eq!(hint(&active, None), "⎿  Queued");
}

#[test]
fn the_transcript_redraws_the_hint_when_the_turn_or_the_key_changes() {
    let mut idle = session(vec![queued("ship", UserTurnStatus::Ready)]);
    let mut cache = TranscriptCache::default();
    let mut hint = |session: &Session, key: Option<&str>| {
        let rows = cache.every_row(TranscriptProps {
            session: session.clone(),
            theme: default_theme(),
            width: 60,
            thinking_tick: 0,
            verbosity: Verbosity::Normal,
            opened: None,
            clock_secs: None,
            thinking_clock_secs: None,
            send_key: key.map(std::sync::Arc::from),
        });
        hints(&text(&rows)).join("")
    };

    assert_eq!(hint(&idle, KEY), "⎿  Queued");
    idle.turns_mut_for_test().push(replying());
    assert_eq!(hint(&idle, KEY), SEND_NOW);
    assert_eq!(hint(&idle, Some("f5")), "⎿  Queued · f5 to send now");
    assert_eq!(hint(&idle, None), "⎿  Queued");
}

#[test]
fn a_queued_message_and_its_hint_are_never_stable() {
    let session = session(vec![
        queued("done", UserTurnStatus::Done),
        replying(),
        queued("ship", UserTurnStatus::Ready),
    ]);

    let rendered = render(&session, KEY, &mut TurnRenderCache::default());
    let stable = text(&rendered.range(0..rendered.stable_line_count));
    let plan = plan_line_commit(&rendered, 0);

    assert!(stable.iter().any(|row| row == "> done"), "{stable:?}");
    for committed in [stable, text(&plan.newly_committed)] {
        assert!(
            !committed
                .iter()
                .any(|row| row == "> ship" || row.starts_with('⎿')),
            "{committed:?}"
        );
    }
}

#[test]
fn copying_a_queued_message_leaves_the_hint_out() {
    let theme = default_theme();
    let block = RenderBlock::UserBlock(UserBlock {
        texts: vec!["one".into(), "two".into()],
        state: UserBlockState::Queued(Some(QueueHint::SendNow("ctrl+enter".into()))),
    });
    let layout = TextLayout::new(block_lines(&block, &theme, 60, Verbosity::Normal), 60);

    let selected: Vec<_> = layout
        .selected_lines(0..layout.offset_of(usize::MAX, 0))
        .collect();

    assert_eq!(plain_text(&selected).trim_end(), "one\n\ntwo");
}

use super::*;
use crate::transcript::cache::{TranscriptCache, TranscriptProps};
use crate::transcript::position::{Position, TranscriptLayout};
use miso_core::tool::ToolResult;
use miso_core::types::{
    ApprovalNote, ApprovedPlan, UserItem, apply_response_text, fixture_tool_result,
};
use std::sync::Arc;

const PATH: &str = "/home/u/.miso/plans/add-login.md";
const VERBOSITIES: [Verbosity; 3] = [Verbosity::Quiet, Verbosity::Normal, Verbosity::Verbose];

fn plan(markdown: &str, note: Option<&str>) -> ApprovedPlan {
    ApprovedPlan {
        path: PATH.into(),
        markdown: markdown.into(),
        note: note.map(|note| ApprovalNote::parse(note).unwrap()),
    }
}

/// The first User Turn of a clean-context Session.
fn plan_turn(plan: &ApprovedPlan) -> Turn {
    let mut turn = UserTurn::for_test(
        Uuid::new_v4(),
        timestamp(),
        &["replaced"],
        UserTurnStatus::Done,
    );
    let item: UserItem =
        serde_json::from_value(serde_json::json!({"text": plan.instruction(), "plan": plan}))
            .unwrap();
    *turn.items_mut_for_test() = imbl::Vector::unit(Arc::new(item));
    Turn::User(turn)
}

/// The completed `request_approval` call of a build that kept the context.
fn approval_call(plan: &ApprovedPlan) -> Item {
    let result = ToolResult::from_execution(Ok(plan.clone().into_output()), false);
    Item::Tool(ToolItem::fixture(
        "plan",
        r#"{"action":"request_approval"}"#,
        ToolItemStatus::Completed,
        Some(result),
    ))
}

fn read_call() -> Item {
    Item::Tool(ToolItem::fixture(
        "read",
        r#"{"path":"a.rs"}"#,
        ToolItemStatus::Completed,
        Some(fixture_tool_result(ToolItemStatus::Completed, "x".into())),
    ))
}

fn session_of(turns: Vec<Turn>) -> Session {
    let mut session = Session::default();
    for turn in turns {
        session.turns_mut_for_test().push(turn);
    }
    session
}

fn kept_context(items: Vec<Item>) -> Session {
    session_of(vec![assistant_turn_with_items(
        TurnStatus::Finalized,
        items,
    )])
}

fn props(session: &Session, width: u16, verbosity: Verbosity) -> TranscriptProps {
    TranscriptProps {
        session: session.clone(),
        theme: default_theme(),
        width,
        thinking_tick: 0,
        verbosity,
        opened: Some(Arc::default()),
        clock_secs: None,
        thinking_clock_secs: None,
        send_key: None,
    }
}

fn text(layout: &TranscriptLayout) -> Vec<String> {
    trimmed_line_texts(&layout.rows(Position::Latest, 200))
        .into_iter()
        .skip_while(String::is_empty)
        .collect()
}

fn drawn(session: &Session, width: u16, verbosity: Verbosity) -> Vec<String> {
    let mut cache = TranscriptCache::default();
    text(cache.lay_out(props(session, width, verbosity)))
}

#[test]
fn both_sources_draw_one_block_with_and_without_a_note_in_every_verbosity() {
    let markdown = "# Login\n\n- add the form";
    let block = [
        "⏺ Plan approved(add-login.md)",
        "  # Login",
        "",
        "  • add the form",
    ];
    let noted = ["", "  Note:", "  keep **it** small", "  # not a heading"];
    for note in [None, Some("keep **it** small\n# not a heading")] {
        let plan = plan(markdown, note);
        let mut expected: Vec<&str> = block.to_vec();
        if note.is_some() {
            expected.extend(noted);
        }
        for session in [
            session_of(vec![plan_turn(&plan)]),
            kept_context(vec![approval_call(&plan)]),
        ] {
            for verbosity in VERBOSITIES {
                assert_eq!(drawn(&session, 80, verbosity), expected, "{verbosity:?}");
                let whole = render_session_lines_with_style_and_tick(
                    &session,
                    &default_theme(),
                    80,
                    0,
                    verbosity,
                );
                assert_eq!(trimmed_line_texts(&whole.to_vec()), expected);
            }
        }
    }
}

#[test]
fn an_approved_call_stands_outside_work_groups_and_is_not_a_tool_call() {
    let plan = plan("Build it.", None);
    let session = kept_context(vec![read_call(), approval_call(&plan), read_call()]);
    assert_eq!(
        drawn(&session, 80, Verbosity::Quiet),
        [
            "▸ 1 tool called",
            "",
            "⏺ Plan approved(add-login.md)",
            "  Build it.",
            "",
            "▸ 1 tool called",
        ]
    );
    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        let drawn = drawn(&session, 80, verbosity).join("\n");
        assert!(!drawn.contains("RequestApproval"), "{drawn}");
        assert!(!drawn.contains("Implement the approved plan"), "{drawn}");
    }
}

#[test]
fn a_message_added_to_a_plan_turn_shows_under_the_block() {
    let Turn::User(mut turn) = plan_turn(&plan("Build it.", None)) else {
        unreachable!()
    };
    let item: UserItem =
        serde_json::from_value(serde_json::json!({"text": "and test it"})).unwrap();
    turn.items_mut_for_test().push_back(Arc::new(item));
    assert_eq!(
        drawn(&session_of(vec![Turn::User(turn)]), 80, Verbosity::Normal),
        [
            "⏺ Plan approved(add-login.md)",
            "  Build it.",
            "",
            "> and test it",
        ]
    );
}

#[test]
fn hidden_text_in_the_plan_note_and_path_is_shown_or_removed() {
    let mut plan = plan("a <!-- unseen --> b", Some("ok\u{202e}no"));
    plan.path = "/plans/a\u{1b}[31mb\nc.md".into();
    let drawn = drawn(&session_of(vec![plan_turn(&plan)]), 80, Verbosity::Normal);
    assert_eq!(
        drawn,
        [
            "⏺ Plan approved(ab c.md)",
            "  a <!-- unseen --> b",
            "",
            "  Note:",
            "  ok\\u{202E}no",
        ]
    );
}

#[test]
fn the_plan_wraps_to_the_width() {
    let plan = plan("alpha beta gamma delta", None);
    let session = session_of(vec![plan_turn(&plan)]);
    assert_eq!(
        drawn(&session, 16, Verbosity::Normal)[1..],
        ["  alpha beta", "  gamma delta"]
    );
}

#[test]
fn an_idle_frame_or_an_unrelated_change_does_not_render_the_plan_again() {
    let approved = plan("# Login\n\n```rust\nfn login() {}\n```", Some("go"));
    let session = session_of(vec![
        plan_turn(&approved),
        assistant_turn_with_items(TurnStatus::Streaming, vec![approval_call(&approved)]),
    ]);

    for verbosity in VERBOSITIES {
        let mut session = session.clone();
        let mut cache = TranscriptCache::default();
        let plans = |layout: &TranscriptLayout| {
            let layouts: Vec<_> = layout.layouts().cloned().collect();
            // The first turn's block, then the call's.
            assert!(layouts.len() >= 2);
            [layouts[0].clone(), layouts[1].clone()]
        };
        let first = plans(cache.lay_out(props(&session, 80, verbosity)));
        let idle = plans(cache.lay_out(props(&session, 80, verbosity)));
        // The turn holding the call changes as the model goes on.
        apply_response_text(&mut session, "Building.").unwrap();
        let streamed = cache.lay_out(props(&session, 80, verbosity));
        assert!(text(streamed).iter().any(|row| row == "⏺ Building."));
        for later in [idle, plans(streamed)] {
            for (before, after) in first.iter().zip(&later) {
                assert!(Arc::ptr_eq(before, after), "{verbosity:?}");
            }
        }
    }
}

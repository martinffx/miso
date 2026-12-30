//! A Plan Review has the whole frame, over every base, and nothing under it is reached.

use super::mouse::{LEFT, mouse, wheel_down, wheel_up};
use super::*;
use miso_core::protocol::Reply;
use miso_core::types::{
    ApprovalNote, BuildContext, PlanDecision, PlanReview, apply_certain_decider, apply_decider,
    apply_start_assistant_turn,
};
use tuirealm::event::{MouseButton, MouseEventKind};

/// `base` with the plan of 80 rows waiting for review.
fn reviewing(base: &Session) -> Session {
    let mut session = base.clone();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fp", "call_p", "plan", r#"{"action":"request_approval"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.request_plan_review(PlanReview {
            tool_item_id: id,
            review_id: uuid::Uuid::new_v4(),
            path: "/tmp/plan.md".into(),
            markdown: numbered("plan row", 80),
        })
    })
    .unwrap();
    assert!(apply_certain_decider(&mut session, |s| {
        s.await_tool_response()
    }));
    session
}

/// Publishes the review over the root as it is, and returns the root without it.
fn review(harness: &mut UiHarness) -> Session {
    let base = harness.sessions[&harness.root.unwrap()].clone();
    harness.model.publish(reviewing(&base));
    base
}

/// The frame holds the review and nothing else.
#[track_caller]
fn assert_only_the_review(harness: &mut UiHarness) {
    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::PlanReview), "{frame}");
    // The review runs from the frame's first row, the plan's, to its last, the footer.
    let (first, last) = (frame.lines().next(), frame.lines().last());
    assert!(first.unwrap().contains("plan row 1"), "{frame}");
    assert!(last.unwrap().contains("esc to cancel"), "{frame}");
    assert!(frame.contains("Approve and clear context"), "{frame}");
    for under in ["line 40", "code mode", "my draft", "/context", "Reviewer"] {
        assert!(!frame.contains(under), "{under}: {frame}");
    }
}

/// The Transcript's rows of the 20-row frame, without the follow control under them, which
/// tells of the review's own call.
fn transcript_rows(frame: &str) -> Vec<&str> {
    frame.lines().take(14).collect()
}

fn resize(harness: &mut UiHarness, width: u16, height: u16) {
    let terminal = harness.model.terminal.as_mut().unwrap();
    terminal.width = width;
    terminal.screen_height = Some(height);
}

#[test]
fn a_plan_review_covers_every_base_at_any_height() {
    type Open = fn() -> UiHarness;
    let bases: [(&str, Open); 4] = [
        ("root", || {
            let mut harness = long_root(20);
            for ch in "my draft".chars() {
                harness.key(Key::Char(ch));
            }
            harness
        }),
        ("viewed Subagent", viewing_a_child),
        ("permissions panel", || {
            let mut harness = long_root(20);
            harness.open_permissions();
            harness
        }),
        ("Usage and Context Panel", || {
            let mut harness = long_root(20);
            harness.model.submit_composer("/context".into());
            harness
        }),
    ];
    for (name, open) in bases {
        for height in [8, 14, 60] {
            let mut harness = open();
            resize(&mut harness, 80, height);
            harness.frame();
            let under = harness.model.screen().base;

            review(&mut harness);

            assert_only_the_review(&mut harness);
            assert_eq!(harness.model.screen().base, under, "{name}");
        }
    }
}

#[test]
fn a_plan_review_is_not_capped_like_other_prompts() {
    let mut harness = long_root(60);
    harness.frame();
    review(&mut harness);

    let frame = harness.frame();

    assert!(frame.matches("plan row").count() > 40, "{frame}");
}

#[test]
fn very_small_frames_draw_a_plan_review_without_a_panic() {
    for height in 0..=5 {
        for width in [0, 1, 10] {
            let mut harness = long_root(20);
            harness.frame();
            review(&mut harness);
            resize(&mut harness, width, height);

            let frame = harness.frame();

            assert_eq!(harness.focus(), Some(Id::PlanReview));
            assert!(!frame.contains("line"), "{width}x{height}: {frame}");
        }
    }
}

#[test]
fn a_following_transcript_still_follows_after_a_review_and_a_resize_under_it() {
    let mut harness = long_root(20);
    harness.frame();
    let base = review(&mut harness);
    harness.frame();
    resize(&mut harness, 40, 9);
    harness.frame();
    harness.tick();
    resize(&mut harness, 80, 20);

    harness.root(base);
    let after = harness.frame();

    assert_eq!(position(&harness), Position::Latest);
    assert!(after.contains("line 40"), "{after}");
}

#[test]
fn a_held_transcript_keeps_its_place_across_a_review_and_a_resize_under_it() {
    let mut harness = long_root(20);
    harness.frame();
    wheel_up(&mut harness, 0);
    wheel_up(&mut harness, 0);
    let held = harness.frame();
    let held_at = position(&harness);

    let base = review(&mut harness);
    harness.frame();
    resize(&mut harness, 40, 3);
    harness.frame();
    harness.tick();
    resize(&mut harness, 80, 20);
    harness.frame();
    harness.tick();
    harness.root(base);

    assert_eq!(transcript_rows(&harness.frame()), transcript_rows(&held));
    assert_eq!(position(&harness), held_at);
}

#[test]
fn the_mouse_reaches_nothing_under_a_plan_review() {
    let mut harness = long_root(20);
    harness.frame();
    wheel_up(&mut harness, 0);
    let held = harness.frame();
    let held_at = position(&harness);
    let base = review(&mut harness);
    harness.frame();

    for row in 0..20 {
        wheel_up(&mut harness, row);
        wheel_down(&mut harness, row);
        wheel_down(&mut harness, row);
        mouse(&mut harness, LEFT, 0, row);
        mouse(
            &mut harness,
            MouseEventKind::Drag(MouseButton::Left),
            9,
            row,
        );
        mouse(&mut harness, MouseEventKind::Up(MouseButton::Left), 9, row);
    }
    harness.frame();
    harness.tick();

    assert_eq!(position(&harness), held_at);
    assert!(harness.commands().is_empty());
    assert_eq!(harness.focus(), Some(Id::PlanReview));
    harness.root(base);
    assert_eq!(transcript_rows(&harness.frame()), transcript_rows(&held));
}

/// Picks the second choice, which the review alone offers.
fn build_with_clean_context(harness: &mut UiHarness) {
    harness.frame();
    harness.advance(Duration::from_secs(2));
    harness.key(Key::Down);
    harness.key(Key::Enter);
    let sent = harness.commands();
    assert!(
        matches!(
            sent.as_slice(),
            [Action::PlanDecision {
                decision: PlanDecision::Approve {
                    context: BuildContext::Clear,
                    ..
                },
                ..
            }]
        ),
        "{sent:?}"
    );
}

#[test]
fn a_modal_open_when_the_review_arrives_closes() {
    let mut harness = long_root(20);
    harness.frame();
    harness.open_picker(PickerKind::Help);
    let help = harness.frame();

    review(&mut harness);
    assert_only_the_review(&mut harness);
    build_with_clean_context(&mut harness);
    // The clean context is a Code Session of its own.
    harness.root(Session::new());
    let frame = harness.frame();

    assert!(help.contains("Esc to close"), "{help}");
    assert!(!frame.contains("Esc to close"), "{frame}");
    assert!(!harness.model.ui.borrow().select(modal_picker_open));
    assert_eq!(harness.focus(), Some(Id::Composer), "{frame}");
}

#[test]
fn the_command_picker_closes_for_a_review_and_the_draft_returns_after_it() {
    let mut harness = long_root(20);
    harness.frame();
    harness.model.composer_store.borrow_mut().edit("keep me", 0);
    // The Command Picker writes its query in front of the draft.
    harness.key(Key::Char('/'));
    harness.key(Key::Char('h'));
    assert_eq!(harness.model.composer_text(), "/h keep me");
    let picking = harness.frame();

    let base = review(&mut harness);
    assert_only_the_review(&mut harness);
    build_with_clean_context(&mut harness);
    harness.root(base);
    let frame = harness.frame();

    assert!(picking.contains("/help"), "{picking}");
    assert!(!frame.contains("/help"), "{frame}");
    assert_eq!(harness.model.composer_text(), "keep me");
    assert_eq!(harness.focus(), Some(Id::Composer), "{frame}");
}

#[test]
fn an_approval_that_follows_a_review_has_the_keys_and_no_picker() {
    let mut harness = long_root(20);
    harness.frame();
    harness.open_picker(PickerKind::Help);
    harness.frame();
    let base = review(&mut harness);
    harness.frame();

    // One publish, so no frame sees nothing waiting between the two.
    let call = simple_call(uuid::Uuid::new_v4(), "Approval test");
    harness.model.publish(session_awaiting(base, vec![call]));
    let frame = harness.frame();

    assert_eq!(harness.focus(), Some(Id::Approval), "{frame}");
    assert!(!harness.model.ui.borrow().select(modal_picker_open));
}

/// Answers the request sent last and runs the frame that reads the reply.
fn answer(harness: &mut UiHarness, reply: Reply) {
    let id = harness.commands_rx.last_request_id().unwrap();
    harness.commands_rx.reply_to(id, reply);
    harness.model.observe_sent();
}

/// The decision sent for a key pressed once the review's wait is over.
fn decided(harness: &mut UiHarness, key: Key) -> Option<PlanDecision> {
    harness.frame();
    harness.advance(Duration::from_secs(2));
    harness.key(key);
    match harness.commands().pop()? {
        Action::PlanDecision { decision, .. } => Some(decision),
        other => panic!("{other:?}"),
    }
}

/// Highlights Revise and types `text`.
fn type_on_revise(harness: &mut UiHarness, text: &str) {
    harness.frame();
    harness.key(Key::Down);
    harness.key(Key::Down);
    for ch in text.chars() {
        harness.key(Key::Char(ch));
        harness.frame();
    }
}

#[test]
fn a_failed_decision_shows_its_reason_in_the_review_and_an_accepted_one_clears_the_text() {
    let mut harness = long_root(20);
    harness.frame();
    let base = review(&mut harness);
    type_on_revise(&mut harness, "split it");
    let revise = PlanDecision::Revise(ApprovalNote::parse("split it").unwrap());
    assert_eq!(decided(&mut harness, Key::Enter), Some(revise.clone()));

    answer(
        &mut harness,
        Reply::Failed {
            message: "startup failed".into(),
        },
    );
    let frame = harness.frame();
    assert!(frame.contains("startup failed"), "{frame}");
    assert_eq!(decided(&mut harness, Key::Enter), Some(revise));

    answer(
        &mut harness,
        Reply::Accepted {
            seqs: std::ops::RangeInclusive::new(1, 0),
            outcome: None,
        },
    );
    harness.model.publish(reviewing(&base));
    let frame = harness.frame();
    assert!(!frame.contains("split it"), "{frame}");
    assert!(!frame.contains("startup failed"), "{frame}");
    assert!(frame.contains("❯ 1. Approve"), "{frame}");
}

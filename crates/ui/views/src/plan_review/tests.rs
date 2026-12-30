use super::*;
use crate::prompt::test_support::{self, shows};
use miso_core::protocol::Action;
use miso_core::types::{
    BuildContext, PlanReview, Session, apply_certain_decider, apply_decider,
    apply_start_assistant_turn,
};
use miso_ui_store::test_support::LiveFixture;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use uuid::Uuid;

fn approve(context: BuildContext) -> PlanDecision {
    PlanDecision::Approve {
        context,
        note: None,
    }
}

fn pending() -> Session {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fp", "call_p", "plan", r#"{"action":"request_approval"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.request_plan_review(PlanReview {
            tool_item_id: id,
            review_id: Uuid::new_v4(),
            path: "/tmp/plan.md".into(),
            markdown: format!("# First\n{}Last", "some words on a long line\n".repeat(80)),
        })
    })
    .unwrap();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    session
}

fn publish(live: &mut LiveFixture, agent: &Shared<AgentStore>, session: &Session) {
    live.seat_on(session);
    let mut store = agent.borrow_mut();
    store.drain_inbound();
    store.pin_root();
    store.observe_prompts();
    assert_eq!(
        miso_ui_store::agent::waiting_kind(store.state()),
        Some(miso_ui_store::agent::WaitingKind::PlanReview)
    );
}

fn draw(view: &mut PlanReviewView, width: u16) -> Vec<String> {
    test_support::rows(width, 20, |f| view.view(f, f.area()))
}

fn press(view: &mut PlanReviewView, code: Key) {
    view.on(&Event::Keyboard(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
    }));
}

#[test]
fn plan_review_routes_each_choice_once_to_the_displayed_version() {
    for (keys, expected) in [
        (vec![Key::Enter], approve(BuildContext::Keep)),
        (vec![Key::Down, Key::Enter], approve(BuildContext::Clear)),
        (vec![Key::Esc], PlanDecision::Dismiss),
        (
            vec![Key::Down, Key::Down, Key::Enter, Key::Char('x'), Key::Enter],
            PlanDecision::Revise(miso_core::types::ApprovalNote::parse("x").unwrap()),
        ),
    ] {
        let mut live = LiveFixture::new();
        let mut commands = live.receiver();
        let agent = Shared::new(live.store());
        let session = pending();
        publish(&mut live, &agent, &session);
        let (clock, now) = test_support::test_clock();
        let mut view = PlanReviewView::new(agent, Shared::<UiStore>::default(), clock);
        let screen = draw(&mut view, 80);
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
        for text in [
            "/tmp/plan.md",
            "# First",
            "Build here",
            "Build with clean context",
            "Send feedback",
        ] {
            assert!(shows(&screen, text), "{screen:?}");
        }
        press(&mut view, Key::End);
        assert!(shows(&draw(&mut view, 80), "Last"));
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
        assert!(shows(&draw(&mut view, 44), "# First"));
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
        for key in keys {
            press(&mut view, key);
            draw(&mut view, 80);
            test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
        }
        press(&mut view, Key::Enter);
        let Action::PlanDecision {
            session_id,
            review_id,
            decision,
        } = commands.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(session_id, session.id());
        assert_eq!(review_id, session.plan_review().unwrap().review_id);
        assert_eq!(decision, expected);
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn plan_review_keeps_blank_feedback_in_the_editor_and_says_why() {
    let mut live = LiveFixture::new();
    let mut commands = live.receiver();
    let agent = Shared::new(live.store());
    publish(&mut live, &agent, &pending());
    let (clock, now) = test_support::test_clock();
    let mut view = PlanReviewView::new(agent, Shared::<UiStore>::default(), clock);
    draw(&mut view, 80);
    test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    for key in [Key::Down, Key::Down, Key::Enter, Key::Char(' '), Key::Enter] {
        press(&mut view, key);
        draw(&mut view, 80);
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    }
    assert!(shows(
        &draw(&mut view, 80),
        "Enter feedback before sending."
    ));
    assert!(commands.try_recv().is_err());

    for key in [Key::Char('x'), Key::Enter] {
        press(&mut view, key);
        draw(&mut view, 80);
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    }
    let expected = PlanDecision::Revise(miso_core::types::ApprovalNote::parse("x").unwrap());
    assert!(matches!(
        commands.try_recv().unwrap(),
        Action::PlanDecision { decision, .. } if decision == expected
    ));
}

#[test]
fn plan_review_refresh_resets_selection_and_scroll_and_requires_a_new_frame() {
    let mut live = LiveFixture::new();
    let mut commands = live.receiver();
    let agent = Shared::new(live.store());
    let mut session = pending();
    publish(&mut live, &agent, &session);
    let (clock, now) = test_support::test_clock();
    let mut view = PlanReviewView::new(agent.clone(), Shared::<UiStore>::default(), clock);
    draw(&mut view, 80);
    test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    press(&mut view, Key::Down);
    press(&mut view, Key::End);
    assert!(shows(&draw(&mut view, 80), "Last"));
    test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    let stale = agent.borrow().shown_plan_review().unwrap().0;
    let mut updated = session.plan_review().unwrap().clone();
    updated.review_id = Uuid::new_v4();
    updated.markdown.insert_str(0, "Updated\n");
    apply_decider(&mut session, |s| s.request_plan_review(updated.clone())).unwrap();
    publish(&mut live, &agent, &session);
    agent
        .borrow_mut()
        .decide_plan(stale, approve(BuildContext::Clear));
    press(&mut view, Key::Enter);
    assert!(commands.try_recv().is_err());
    assert!(shows(&draw(&mut view, 80), "Updated"));
    test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    press(&mut view, Key::Enter);
    assert!(
        matches!(commands.try_recv().unwrap(), Action::PlanDecision{review_id,decision,..} if review_id==updated.review_id && decision==approve(BuildContext::Keep))
    );
}

#[test]
fn plan_review_retries_the_same_draft_after_rejection_or_failed_startup() {
    use miso_core::protocol::Reply;
    use miso_core::types::event::Rejection;

    for (reply, expected) in [
        (
            Reply::Rejected {
                reason: Rejection::NotWaiting,
            },
            Rejection::NotWaiting.to_string(),
        ),
        (
            Reply::Failed {
                message: "startup failed".into(),
            },
            "startup failed".to_owned(),
        ),
    ] {
        let mut live = LiveFixture::new();
        let mut commands = live.receiver();
        let agent = Shared::new(live.store());
        let session = pending();
        publish(&mut live, &agent, &session);
        let (clock, now) = test_support::test_clock();
        let mut view = PlanReviewView::new(agent.clone(), Shared::<UiStore>::default(), clock);
        draw(&mut view, 80);
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
        press(&mut view, Key::Down);
        press(&mut view, Key::Enter);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Action::PlanDecision { decision, .. }
                if decision == approve(BuildContext::Clear)
        ));
        draw(&mut view, 80);
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
        press(&mut view, Key::Enter);
        assert!(commands.try_recv().is_err());
        commands.reply_to(commands.last_request_id().unwrap(), reply);
        {
            let mut store = agent.borrow_mut();
            store.drain_inbound();
            let failures = store.drain_replies().prompt_failures;
            let [miso_ui_store::agent::PromptFailure::PlanReview { review_id, reason }] =
                failures.as_slice()
            else {
                panic!("expected the failed decision, got {failures:?}");
            };
            assert_eq!(*review_id, session.plan_review().unwrap().review_id);
            assert_eq!(reason, &expected);
            store.reopen_prompts(&failures);
        }
        draw(&mut view, 80);
        test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
        press(&mut view, Key::Enter);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Action::PlanDecision { review_id, decision, .. }
                if review_id == session.plan_review().unwrap().review_id
                    && decision == approve(BuildContext::Clear)
        ));
    }
}

#[test]
fn plan_review_shows_controls_and_can_be_closed_after_loss() {
    let mut live = LiveFixture::new();
    let mut commands = live.receiver();
    let agent = Shared::new(live.store());
    let mut session = pending();
    let mut plan = session.plan_review().unwrap().clone();
    plan.review_id = Uuid::new_v4();
    plan.path = "/tmp/\x1b]path.md".into();
    plan.markdown = "literal \\u{1b}\n\x1b]hidden task".into();
    apply_decider(&mut session, |s| s.request_plan_review(plan.clone())).unwrap();
    publish(&mut live, &agent, &session);
    let (clock, now) = test_support::test_clock();
    let mut view = PlanReviewView::new(agent.clone(), Shared::<UiStore>::default(), clock);
    let mut render = || {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        terminal.draw(|f| view.view(f, f.area())).unwrap();
        terminal.backend().buffer().clone()
    };
    assert_eq!(render(), render());
    let rows = draw(&mut view, 80);
    test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    for text in [
        r"/tmp/\u{1b}]path.md",
        r"literal \\u{1b}",
        r"\u{1b}]hidden task",
    ] {
        assert!(shows(&rows, text), "{rows:?}");
    }
    press(&mut view, Key::Enter);
    assert!(matches!(
        commands.try_recv().unwrap(),
        Action::PlanDecision { .. }
    ));
    draw(&mut view, 80);
    test_support::advance(&now, crate::prompt::HELD_KEY_DWELL);
    press(&mut view, Key::Esc);
    assert!(agent.borrow().shown_plan_review().is_some());
    assert!(commands.try_recv().is_err());
    miso_ui_store::test_support::disconnect(&live.wire, &mut agent.borrow_mut());
    press(&mut view, Key::Esc);
    assert!(agent.borrow().shown_plan_review().is_none());
    assert!(commands.try_recv().is_err());
}

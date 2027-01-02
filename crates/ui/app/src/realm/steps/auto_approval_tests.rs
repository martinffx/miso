use super::*;
use miso_core::protocol::Reply;
use miso_core::types::Session;
use miso_core::types::event::Rejection;
use miso_ui_store::test_support::{ActionReceiver, LiveFixture};
use miso_ui_store::turn::{SessionTurnMemo, TurnAction, TurnSummary, shown_turn};

struct AutoRig {
    fixture: LiveFixture,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    observed: Option<Seen>,
    sent: ActionReceiver,
}

impl AutoRig {
    fn new() -> Self {
        let fixture = LiveFixture::new();
        let sent = fixture.receiver();
        let agent = Shared::new(fixture.store());
        Self {
            fixture,
            agent,
            ui: Shared::default(),
            composer: Shared::new(ComposerStore::new(Arc::default())),
            observed: None,
            sent,
        }
    }

    fn observe(&mut self) -> bool {
        self.agent.borrow_mut().drain_inbound();
        let refocus = observe(&mut self.observed, &self.agent, &self.ui, &self.composer).refocus;
        shown_prompt(&self.agent, &self.ui);
        refocus
    }

    fn publish(&mut self, change: impl FnOnce(&mut Session)) -> bool {
        self.fixture.edit(change);
        self.observe()
    }

    fn notice(&self) -> Option<String> {
        match self.ui.borrow().select(|state| state.turn.notice()) {
            Some(TurnSummary::Error(message) | TurnSummary::Notice(message)) => Some(message),
            _ => None,
        }
    }

    fn shown_summary(&self) -> TurnSummary {
        let state = self.ui.borrow().select(|state| state.turn.clone());
        shown_turn(
            &self.agent.borrow(),
            &state,
            &mut SessionTurnMemo::default(),
        )
        .summary
    }
}

#[test]
fn auto_approval_unavailable_rejection_surfaces_failure_notice_without_publish() {
    let mut rig = AutoRig::new();
    rig.observe();

    assert!(rig.agent.borrow_mut().set_auto_approval(true));
    rig.sent.try_recv().unwrap();
    let id = rig.sent.last_request_id().unwrap();
    rig.sent.reply_to(
        id,
        Reply::Rejected {
            reason: Rejection::AutoApprovalUnavailable(
                "set decision_model to use auto approval".into(),
            ),
        },
    );

    // No Session was published, so `observe` takes the unchanged-Session path.
    rig.observe();

    assert_eq!(
        rig.notice().as_deref(),
        Some("set decision_model to use auto approval")
    );
    assert_eq!(
        rig.shown_summary(),
        TurnSummary::Error("set decision_model to use auto approval".into())
    );

    // Cleared notice does not reappear on subsequent frames.
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Notice(None)));
    rig.observe();
    assert_eq!(rig.notice(), None);
}

#[test]
fn auto_approval_unavailable_rejection_also_surfaces_when_paired_with_a_publish() {
    let mut rig = AutoRig::new();
    rig.observe();

    assert!(rig.agent.borrow_mut().set_auto_approval(true));
    rig.sent.try_recv().unwrap();
    let id = rig.sent.last_request_id().unwrap();
    rig.sent.reply_to(
        id,
        Reply::Rejected {
            reason: Rejection::AutoApprovalUnavailable("OPENAI_API_KEY missing".into()),
        },
    );

    rig.publish(|session| {
        miso_core::types::apply_model(session, "openai/gpt-5.5".parse().unwrap());
    });

    assert_eq!(rig.notice().as_deref(), Some("OPENAI_API_KEY missing"));
}

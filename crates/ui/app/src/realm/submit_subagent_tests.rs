//! A submission written in a Subagent's view: where it goes, and which draft the answer settles
//! or leaves, whichever agent is viewed when the answer comes. Driven through the stores, the
//! submit path and the frame's settle step; asserted on commands sent and drafts shown.

use crate::realm::steps::observe;
use miso_core::protocol::{Action, Outcome, Reply};
use miso_core::types::Session;
use miso_core::types::event::Rejection;
use miso_ui_store::agent::SubmissionSource;
use miso_ui_store::agent::awaiting;
use miso_ui_store::composer::{ComposerStore, DraftKind};
use miso_ui_store::test_support::{ActionReceiver, LiveFixture, accepted};
use miso_ui_store::turn::SessionTurnMemo;
use miso_ui_store::{AgentStore, Shared, UiStore};
use miso_ui_views::send_submission;
use uuid::Uuid;

struct Rig {
    fixture: LiveFixture,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    turn: Shared<SessionTurnMemo>,
    composer: Shared<ComposerStore>,
    observed: Option<Session>,
    sent: ActionReceiver,
}

impl Rig {
    fn new() -> Self {
        let fixture = LiveFixture::new();
        let sent = fixture.receiver();
        let agent = Shared::new(fixture.store());
        let mut rig = Self {
            fixture,
            agent,
            ui: Shared::default(),
            turn: Shared::default(),
            composer: Shared::new(ComposerStore::new(std::sync::Arc::default())),
            observed: None,
            sent,
        };
        rig.frame();
        rig
    }

    fn root(&self) -> Uuid {
        self.fixture.live.session().id()
    }

    /// The user views `agent` and types `text` there.
    fn type_in(&self, agent: Option<Uuid>, text: &str) {
        let mut composer = self.composer.borrow_mut();
        composer.view(agent);
        composer.edit(text, text.chars().count());
    }

    /// Enter in the agent viewed, as the Composer sends it.
    fn enter(&self) -> bool {
        let (text, kind, agent) = {
            let composer = self.composer.borrow();
            (
                composer.draft().to_string(),
                composer.draft_kind(),
                composer.viewed(),
            )
        };
        send_submission(
            &self.agent,
            &self.ui,
            &self.turn,
            &self.composer,
            text.clone(),
            SubmissionSource::Composer {
                draft: text,
                kind,
                agent,
            },
        )
    }

    /// The Agent answers the submission sent last, and a frame follows.
    fn answer(&mut self, reply: Reply) {
        let id = awaiting(self.agent.borrow().state()).unwrap().id;
        self.sent.reply_to_submission(id, reply);
        self.frame();
    }

    fn frame(&mut self) {
        self.agent.borrow_mut().drain_inbound();
        observe(&mut self.observed, &self.agent, &self.ui, &self.composer);
    }

    /// The draft of `agent`, shown.
    fn draft_of(&self, agent: Option<Uuid>) -> String {
        self.composer.borrow_mut().view(agent);
        self.composer.borrow().draft().to_string()
    }
}

#[test]
fn a_message_and_a_shell_draft_go_to_the_subagent_they_were_written_in() {
    let mut rig = Rig::new();
    let (steered, shelled) = (Uuid::new_v4(), Uuid::new_v4());
    rig.type_in(Some(steered), "use the cache");
    assert!(rig.enter());
    assert!(matches!(
        rig.sent.try_recv_to().unwrap(),
        (to, Action::SubmitComposer { text, .. }) if to == steered && text == "use the cache"
    ));
    rig.answer(accepted(Outcome::UserTurn));

    rig.type_in(Some(shelled), "!ls -la");
    assert!(rig.enter());
    assert!(matches!(
        rig.sent.try_recv_to().unwrap(),
        (to, Action::SubmitShell { command, .. }) if to == shelled && command == "ls -la"
    ));
}

#[test]
fn a_built_in_typed_in_a_subagents_view_goes_to_main() {
    for text in ["/clear", "/model", "/config", "/quit", "/help me"] {
        let mut rig = Rig::new();
        rig.type_in(Some(Uuid::new_v4()), text);

        assert!(rig.enter(), "{text}");

        let (to, action) = rig.sent.try_recv_to().unwrap();
        assert_eq!(to, rig.root(), "{text}");
        assert!(matches!(action, Action::SubmitComposer { .. }), "{text}");
    }
}

#[test]
fn a_plan_task_typed_in_a_subagents_view_goes_to_main_and_settles_that_draft() {
    let mut rig = Rig::new();
    let sub = Uuid::new_v4();
    rig.type_in(None, "main's own words");
    rig.type_in(Some(sub), "/plan add a cache");

    assert!(rig.enter());

    assert_eq!(
        rig.sent.try_recv_to().unwrap(),
        (rig.root(), Action::SetMode("plan".into()))
    );
    let (to, action) = rig.sent.try_recv_to().unwrap();
    assert_eq!(to, rig.root());
    assert!(
        matches!(action, Action::SubmitComposer { ref text, .. } if text == "add a cache"),
        "{action:?}"
    );
    assert!(rig.sent.try_recv_to().is_err(), "the Subagent gets nothing");

    rig.answer(accepted(Outcome::UserTurn));

    assert_eq!(rig.draft_of(Some(sub)), "");
    assert_eq!(rig.draft_of(None), "main's own words");
}

#[test]
fn a_refused_plan_task_keeps_the_typed_command() {
    let mut rig = Rig::new();
    rig.type_in(None, "/plan /broken");
    assert!(rig.enter());
    while rig.sent.try_recv_to().is_ok() {}

    rig.answer(Reply::Rejected {
        reason: Rejection::TooLarge,
    });

    assert!(awaiting(rig.agent.borrow().state()).is_none());
    assert_eq!(rig.draft_of(None), "/plan /broken");
}

#[test]
fn clear_sent_from_a_subagents_view_resets_the_session_and_settles_that_draft() {
    let mut rig = Rig::new();
    let sub = Uuid::new_v4();
    rig.type_in(None, "main's own words");
    rig.type_in(Some(sub), "/clear");
    assert!(rig.enter());
    let (to, _) = rig.sent.try_recv_to().unwrap();
    assert_eq!(
        to,
        rig.root(),
        "the Daemon starts a new Session for a root request"
    );

    rig.answer(accepted(Outcome::NewSession { session_id: None }));

    assert!(awaiting(rig.agent.borrow().state()).is_none());
    assert_eq!(rig.draft_of(Some(sub)), "");
    assert_eq!(rig.draft_of(None), "main's own words");
}

#[test]
fn auto_and_yolo_sent_from_a_subagents_view_change_the_root_session() {
    for (text, expected) in [
        ("/auto", Action::SetAutoApproval(true)),
        ("/yolo", Action::SetYolo(true)),
    ] {
        let mut rig = Rig::new();
        let sub = Uuid::new_v4();
        rig.type_in(None, "main's own words");
        rig.type_in(Some(sub), text);

        assert!(rig.enter(), "{text}");

        assert_eq!(rig.sent.try_recv_to().unwrap(), (rig.root(), expected));
        assert_eq!(rig.draft_of(Some(sub)), "", "{text}: the draft settled");
        assert_eq!(rig.draft_of(None), "main's own words", "{text}");
    }
}

#[test]
fn a_submission_for_a_subagent_accepted_after_the_view_went_back_to_main_clears_the_subagents_draft()
 {
    let mut rig = Rig::new();
    let sub = Uuid::new_v4();
    rig.type_in(Some(sub), "steer");
    assert!(rig.enter());
    rig.sent.try_recv_to().unwrap();
    rig.type_in(None, "steer");

    rig.answer(accepted(Outcome::UserTurn));

    assert_eq!(
        rig.draft_of(None),
        "steer",
        "main's draft is the same text and stays"
    );
    assert_eq!(rig.draft_of(Some(sub)), "");
}

#[test]
fn a_refusal_after_the_view_changed_keeps_the_text_with_the_agent_it_was_written_for() {
    let mut rig = Rig::new();
    let (steered, shelled) = (Uuid::new_v4(), Uuid::new_v4());
    for (agent, text) in [(steered, "steer"), (shelled, "!ls")] {
        rig.type_in(Some(agent), text);
        assert!(rig.enter());
        rig.sent.try_recv_to().unwrap();
        rig.type_in(None, "main's own words");

        rig.answer(Reply::Rejected {
            reason: Rejection::Blank,
        });

        assert!(awaiting(rig.agent.borrow().state()).is_none());
        assert_eq!(rig.draft_of(None), "main's own words");
    }
    assert_eq!(rig.draft_of(Some(steered)), "steer");
    assert_eq!(rig.draft_of(Some(shelled)), "ls");
    assert_eq!(rig.composer.borrow().draft_kind(), DraftKind::Shell);
}

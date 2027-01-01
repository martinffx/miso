use super::*;
use miso_core::protocol::Action;
use miso_core::protocol::{QuestionId, QuestionResponse};
use miso_core::provider::types::{PauseReason, ProviderPause};
use miso_core::question::QuestionReply;
use miso_core::types::Session;
use miso_core::types::{LiveChange, RunOutcome, apply_certain_decider, apply_start_assistant_turn};
use miso_ui_store::Shared;
use miso_ui_store::agent::prompt_head;
use miso_ui_store::agent::{ApprovalCall, SubmissionSource};
use miso_ui_store::composer::DraftKind;
use miso_ui_store::test_support::{self, LiveFixture};
use miso_ui_store::turn::{TurnSummary, write_turn};
use miso_ui_store::ui::{UiAction, exit_armed, inspected, quit};
use std::sync::Arc;
use std::time::Duration;

mod approval_cancel;

/// A Session whose assistant turn is streaming.
fn streaming() -> Session {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    session
}

/// A Session whose response is complete with one shell call waiting for approval.
fn approving() -> Session {
    test_support::approving(1).0
}

/// A Session whose response is complete with one question asked.
fn asking() -> Session {
    test_support::asking(1).0
}

/// A Session with no open turn.
fn settled() -> Session {
    Session::default()
}

/// The stores an interrupt reads, over a Session the Agent published.
struct Scene {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    turn: Shared<SessionTurnMemo>,
    now: Instant,
    commands: miso_ui_store::test_support::ActionReceiver,
    _live: LiveFixture,
}

impl Scene {
    fn over(mut session: Session) -> Self {
        let mut live = LiveFixture::new();
        session.set_id_for_test(live.live.session().id());
        let commands = live.receiver();
        let mut agent = live.store();
        live.edit(|root| *root = session);
        agent.drain_inbound();
        agent.pin_root();
        agent.observe_prompts();
        Self {
            agent: Shared::new(agent),
            ui: Shared::default(),
            composer: Shared::new(ComposerStore::new(Arc::default())),
            turn: Shared::default(),
            now: Instant::now(),
            commands,
            _live: live,
        }
    }

    fn drafting(self, text: &str) -> Self {
        self.composer.borrow_mut().edit(text, text.len());
        self
    }

    fn awaiting(self) -> Self {
        self.agent
            .borrow_mut()
            .submit("hi".into(), SubmissionSource::Picker)
            .unwrap();
        self
    }

    /// The connection is lost for good, then the frame notices the Agent is gone.
    fn gone(self) -> Self {
        test_support::disconnect(&self._live.wire, &mut self.agent.borrow_mut());
        self.agent.borrow_mut().mark_closed();
        self
    }

    /// The Daemon said it is stopping because the user asked it to (`miso stop`).
    fn stopped(self) -> Self {
        self._live.wire.arrive(miso_client::Inbound::Message(
            miso_client::ServerMessage::DaemonStopped,
        ));
        self.agent.borrow_mut().drain_inbound();
        self.agent.borrow_mut().pin_root();
        assert!(self.agent.borrow().is_stopped(), "the store is stopped");
        self
    }

    fn armed(self) -> Self {
        let draft = self.composer.borrow().draft().clone();
        self.ui.borrow_mut().dispatch(UiAction::ArmExit {
            at: self.now,
            draft,
        });
        self
    }

    /// What the order says for a press a moment after the scene was set up.
    pub(crate) fn press(&self, source: InterruptSource, prompt_drawn: bool) -> InterruptAction {
        let press = Press {
            source,
            prompt_drawn,
            now: self.now + Duration::from_millis(10),
        };
        let shown = miso_ui_store::turn::shown_turn(
            &self.agent.borrow(),
            &self.ui.borrow().select(|state| state.turn.clone()),
            &mut self.turn.borrow_mut(),
        );
        interrupt_action(
            &self.agent.borrow(),
            &self.ui.borrow(),
            &self.composer.borrow(),
            &shown.summary,
            press,
        )
    }

    fn interrupter(&self) -> Interrupter {
        let now = self.now + Duration::from_millis(10);
        Interrupter::new(
            self.agent.clone(),
            self.ui.clone(),
            self.composer.clone(),
            self.turn.clone(),
            Arc::new(move || now),
        )
    }

    fn root_id(&self) -> uuid::Uuid {
        self.agent.borrow().root().unwrap().id()
    }

    fn requests(&mut self) -> Vec<(uuid::Uuid, Action)> {
        std::iter::from_fn(|| self.commands.try_recv_to().ok()).collect()
    }
}

use InterruptAction::*;
use InterruptSource::{CtrlC, Esc};

#[test]
fn the_interrupt_order_is_prompt_then_work_then_draft_then_exit() {
    type Case = (
        &'static str,
        Scene,
        InterruptSource,
        bool,
        fn(&Scene) -> InterruptAction,
    );
    let cases: Vec<Case> = vec![
        (
            "a drawn approval cancels its own session's turn",
            Scene::over(approving()).drafting("keep"),
            Esc,
            true,
            |scene| CancelTurn(scene.root_id()),
        ),
        (
            "a prompt not yet drawn acts like the Composer: work is cancelled",
            Scene::over(approving()),
            CtrlC,
            false,
            |_| CancelWork,
        ),
        (
            "a prompt not yet drawn, with the Agent gone, acts like the Composer: the draft",
            Scene::over(approving()).drafting("keep").gone(),
            Esc,
            false,
            |_| ClearDraft,
        ),
        (
            "a prompt on screen never arms the exit",
            Scene::over(approving()).gone(),
            CtrlC,
            false,
            |_| Nothing,
        ),
        (
            "a question is not interrupted by the order: work comes next",
            Scene::over(asking()),
            CtrlC,
            true,
            |_| CancelWork,
        ),
        (
            "Ctrl-C clears the draft before it cancels streaming work",
            Scene::over(streaming()).drafting("text"),
            CtrlC,
            false,
            |_| ClearDraft,
        ),
        (
            "Esc cancels streaming work and leaves the draft",
            Scene::over(streaming()).drafting("keep"),
            Esc,
            false,
            |_| CancelWork,
        ),
        (
            "text a submission still holds is not a draft to clear",
            Scene::over(settled()).drafting("sent").awaiting(),
            CtrlC,
            false,
            |_| CancelWork,
        ),
        (
            "a submission the Agent has not answered is active work",
            Scene::over(settled()).awaiting(),
            Esc,
            false,
            |_| CancelWork,
        ),
        (
            "work with the Agent gone falls through to the draft",
            Scene::over(streaming()).drafting("keep").gone(),
            CtrlC,
            false,
            |_| ClearDraft,
        ),
        (
            "work with the Agent gone and no draft falls through to the exit",
            Scene::over(streaming()).gone(),
            CtrlC,
            false,
            |_| ArmExit,
        ),
        (
            "an idle draft is cleared by Ctrl-C",
            Scene::over(settled()).drafting("keep"),
            CtrlC,
            false,
            |_| ClearDraft,
        ),
        (
            "an idle draft is cleared by Esc",
            Scene::over(settled()).drafting("keep"),
            Esc,
            false,
            |_| ClearDraft,
        ),
        (
            "Ctrl-C on an idle empty Composer arms the exit",
            Scene::over(settled()),
            CtrlC,
            false,
            |_| ArmExit,
        ),
        (
            "Esc on an idle empty Composer does nothing",
            Scene::over(settled()),
            Esc,
            false,
            |_| Nothing,
        ),
        (
            "Ctrl-C inside the window confirms the exit",
            Scene::over(settled()).armed(),
            CtrlC,
            false,
            |_| Exit,
        ),
        (
            "Esc inside the window does not confirm the exit",
            Scene::over(settled()).armed(),
            Esc,
            false,
            |_| Nothing,
        ),
        (
            "an exit armed on another draft is armed again",
            Scene::over(settled()).drafting("x").armed().drafting(""),
            CtrlC,
            false,
            |_| ArmExit,
        ),
    ];
    for (name, scene, source, drawn, expected) in cases {
        let expected = expected(&scene);
        assert_eq!(scene.press(source, drawn), expected, "{name}");
    }
}

/// Writes the UI's own summary over the current turn inputs, as an interruption does.
fn hold(scene: &Scene, summary: TurnSummary) {
    write_turn(&scene.agent, &scene.ui, summary);
}

#[test]
fn a_shown_interruption_is_not_active_work_but_a_still_streaming_root_is() {
    let idle = Scene::over(settled());
    hold(&idle, TurnSummary::Interrupted);
    assert_eq!(idle.press(CtrlC, false), ArmExit);

    let draining = Scene::over(streaming());
    hold(&draining, TurnSummary::Interrupted);
    assert_eq!(draining.press(CtrlC, false), CancelWork);

    let shown_active = Scene::over(settled());
    hold(&shown_active, TurnSummary::Streaming);
    assert_eq!(shown_active.press(Esc, false), CancelWork);
}

#[test]
fn a_question_declined_after_the_agent_is_gone_stays_hidden_and_ctrl_c_reaches_exit() {
    let scene = Scene::over(asking()).gone();
    let id: QuestionId = prompt_head(scene.agent.borrow().state())
        .unwrap()
        .shown_question()
        .unwrap()
        .0
        .id;
    scene.agent.borrow_mut().reply(QuestionResponse {
        id,
        reply: QuestionReply::Declined {},
    });
    assert_eq!(scene.press(CtrlC, false), ArmExit);
}

#[test]
fn ctrl_c_reaches_the_exit_when_a_cancel_never_lands() {
    for (name, mut scene) in [
        ("a turn", Scene::over(streaming())),
        (
            "a submission",
            Scene::over(settled()).drafting("sent").awaiting(),
        ),
    ] {
        scene.requests();
        scene.interrupter().press(CtrlC, false);
        assert_eq!(scene.requests().len(), 1, "{name}: the cancel is sent");
        assert_eq!(scene.press(Esc, false), CancelWork, "{name}");

        // The Session still shows the work as active.
        assert_eq!(scene.press(CtrlC, false), ArmExit, "{name}");
        scene.interrupter().press(CtrlC, false);
        assert!(!scene.ui.borrow().select(quit), "{name}");
        scene.interrupter().press(CtrlC, false);
        assert!(scene.ui.borrow().select(quit), "{name}");
    }
}

#[test]
fn carrying_out_a_cancel_sends_it_holds_the_interruption_and_disarms_the_exit() {
    let mut scene = Scene::over(streaming()).armed();

    scene.interrupter().press(CtrlC, false);

    assert_eq!(
        scene.requests(),
        vec![(
            scene.root_id(),
            miso_ui_store::test_support::cancel_of(scene.agent.borrow().root().unwrap())
        )]
    );
    assert_eq!(
        miso_ui_store::turn::shown_turn(
            &scene.agent.borrow(),
            &scene.ui.borrow().select(|state| state.turn.clone()),
            &mut scene.turn.borrow_mut(),
        )
        .summary,
        TurnSummary::Interrupted
    );
    let draft = scene.composer.borrow().draft().clone();
    assert!(
        !scene
            .ui
            .borrow()
            .select(|ui| exit_armed(ui, scene.now, &draft))
    );
}

#[test]
fn carrying_out_a_drawn_approval_cancels_the_root_session() {
    let mut scene = Scene::over(approving());

    scene.interrupter().press(Esc, true);

    assert_eq!(
        scene.requests(),
        vec![(
            scene.root_id(),
            miso_ui_store::test_support::cancel_of(scene.agent.borrow().root().unwrap())
        )]
    );
}

#[test]
fn carrying_out_a_child_approval_denies_its_open_calls_only_and_never_cancels() {
    use miso_core::protocol::Decision;
    use miso_core::types::Session;
    let mut scene = Scene::over(settled());
    let root = scene.agent.borrow().root().unwrap().clone();
    let metadata = test_support::child_with_outcome(&root, "Reviewer", None)
        .delegation()
        .unwrap()
        .clone();
    let (waiting, ids) = test_support::approving(3);
    let child = Session::delegated_from(waiting, metadata);
    let child_id = child.id();
    scene._live.edit(|root| root.live_mut().put_child(child));
    miso_ui_store::test_support::drain_load(&mut scene.agent.borrow_mut());
    scene.agent.borrow_mut().pin_root();
    scene.agent.borrow_mut().observe_children();
    scene.agent.borrow_mut().observe_prompts();
    // One call was already decided: its decision is on its way.
    assert!(
        scene
            .agent
            .borrow_mut()
            .decide(ids[0], Decision::Approve { note: None })
    );
    scene.requests();

    scene.interrupter().press(Esc, true);

    let denial = |id| {
        (
            child_id,
            Action::ToolApproval {
                tool_item_id: id,
                decision: Decision::Deny { note: None },
            },
        )
    };
    assert_eq!(scene.requests(), vec![denial(ids[1]), denial(ids[2])]);

    // Every call is decided now: a repeated interrupt sends nothing.
    scene.interrupter().press(Esc, true);
    assert_eq!(scene.requests(), vec![]);
}

#[test]
fn carrying_out_the_draft_and_exit_steps() {
    let scene = Scene::over(settled()).drafting("keep");
    scene.interrupter().press(CtrlC, false);
    assert!(scene.composer.borrow().draft().is_empty());

    scene.interrupter().press(CtrlC, false);
    assert!(!scene.ui.borrow().select(quit));
    let draft = scene.composer.borrow().draft().clone();
    assert!(scene.ui.borrow().select(|ui| exit_armed(
        ui,
        scene.now + Duration::from_millis(10),
        &draft
    )));

    scene.interrupter().press(CtrlC, false);
    assert!(scene.ui.borrow().select(quit));
}

fn call(id: ItemId) -> ApprovalCall {
    ApprovalCall {
        tool_item_id: id,
        request: miso_core::tool::ApprovalRequest {
            subject: miso_core::tool::ApprovalSubject::Other,
            title: "Run shell command".into(),
            details: serde_json::json!({"command": "pwd"}),
        },
        escalation_reason: None,
    }
}

fn calls_head(owner: Owner, calls: Vec<(ItemId, ItemState)>) -> PromptHead {
    PromptHead {
        owner,
        external: Vec::new(),
        calls: calls
            .into_iter()
            .map(|(id, state)| (call(id), state))
            .collect(),
        questions: Vec::new(),
    }
}

#[test]
fn an_external_child_permission_only_interrupts_the_child() {
    let child = uuid::Uuid::new_v4();
    let mut head = calls_head(Owner::Child(child), vec![]);
    head.external.push((
        miso_core::types::ExternalPermission {
            id: ItemId::new_v4(),
            call_id: "call".into(),
            title: "Try".into(),
            options: vec![],
        },
        ItemState::Open,
    ));
    assert_eq!(
        prompt_interrupt(Some(&head), true),
        Some(InterruptAction::CancelViewed(child))
    );
}

#[test]
fn an_undrawn_prompt_leaves_the_interrupt_to_the_composer() {
    let head = calls_head(
        Owner::Root(uuid::Uuid::new_v4()),
        vec![(uuid::Uuid::new_v4(), ItemState::Open)],
    );
    assert_eq!(prompt_interrupt(Some(&head), false), None);
    assert_eq!(prompt_interrupt(None, true), None);
}

#[test]
fn a_root_prompt_cancels_the_root_turn_and_a_child_prompt_denies_its_open_calls() {
    let root = uuid::Uuid::new_v4();
    let head = calls_head(
        Owner::Root(root),
        vec![(uuid::Uuid::new_v4(), ItemState::Open)],
    );
    assert_eq!(
        prompt_interrupt(Some(&head), true),
        Some(InterruptAction::CancelTurn(root))
    );

    let (open, sent) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let head = calls_head(
        Owner::Child(uuid::Uuid::new_v4()),
        vec![(open, ItemState::Open), (sent, ItemState::Sent)],
    );
    assert_eq!(
        prompt_interrupt(Some(&head), true),
        Some(InterruptAction::DenyCalls(vec![open]))
    );
}

#[test]
fn a_child_whose_decisions_are_all_on_their_way_swallows_a_repeated_interrupt() {
    let head = calls_head(
        Owner::Child(uuid::Uuid::new_v4()),
        vec![(uuid::Uuid::new_v4(), ItemState::Sent)],
    );
    assert_eq!(
        prompt_interrupt(Some(&head), true),
        Some(InterruptAction::Nothing)
    );
}

#[test]
fn a_question_on_screen_is_not_interrupted() {
    let head = calls_head(Owner::Root(uuid::Uuid::new_v4()), Vec::new());
    assert_eq!(prompt_interrupt(Some(&head), true), None);
}

/// A Session with one user turn, in `status`, over a Provider error.
fn failed_over(status: Option<miso_core::types::UserTurnStatus>) -> Session {
    use miso_core::types::{UserMessage, UserTurnStatus, apply_decider};
    let mut session = Session::default();
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("@file"))
    })
    .unwrap();
    match status {
        Some(UserTurnStatus::Materializing) => {
            let miso_core::types::Turn::User(user) = &mut session.turns_mut_for_test()[0] else {
                panic!("user");
            };
            user.set_status_for_test(UserTurnStatus::Materializing);
        }
        _ => apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap(),
    }
    session
        .live_mut()
        .set_error(miso_core::protocol::AgentError::Other("provider".into()));
    session
}

#[test]
fn preparation_still_reading_files_after_a_provider_error_is_work_to_cancel() {
    let scene = Scene::over(failed_over(Some(
        miso_core::types::UserTurnStatus::Materializing,
    )));
    let shown = miso_ui_store::turn::shown_turn(
        &scene.agent.borrow(),
        &scene.ui.borrow().select(|state| state.turn.clone()),
        &mut scene.turn.borrow_mut(),
    );
    assert!(shown.materializing);

    assert_eq!(scene.press(CtrlC, false), CancelWork);
}

#[test]
fn a_ready_turn_kept_after_a_provider_error_does_not_block_the_exit() {
    let scene = Scene::over(failed_over(None));

    assert_eq!(scene.press(CtrlC, false), ArmExit);
}

/// A Scene whose Composer holds an open Shell Draft with `command` typed.
fn shell_drafting(scene: Scene, command: &str) -> Scene {
    let typed = format!("!{command}");
    scene.composer.borrow_mut().edit(&typed, typed.len());
    assert_eq!(scene.composer.borrow().draft_kind(), DraftKind::Shell);
    scene
}

#[test]
fn the_first_esc_or_ctrl_c_closes_a_shell_draft_before_any_other_interrupt() {
    for source in [Esc, CtrlC] {
        for (name, scene) in [
            ("streaming work", Scene::over(streaming())),
            ("an idle Session", Scene::over(settled())),
            ("an armed exit", Scene::over(settled()).armed()),
        ] {
            let scene = shell_drafting(scene, "ls");

            assert_eq!(scene.press(source, false), CloseShellDraft, "{name}");
        }
    }
}

#[test]
fn closing_a_shell_draft_keeps_its_text_and_the_next_press_is_the_usual_interrupt() {
    let scene = shell_drafting(Scene::over(streaming()), "ls");

    scene.interrupter().press(Esc, false);

    assert_eq!(scene.composer.borrow().draft_kind(), DraftKind::Prompt);
    assert_eq!(scene.composer.borrow().draft().to_string(), "ls");
    assert_eq!(scene.press(Esc, false), CancelWork);
}

#[test]
fn ctrl_c_on_an_empty_shell_draft_closes_it_without_arming_the_exit_and_the_next_one_arms_it() {
    let scene = shell_drafting(Scene::over(settled()), "");

    assert_eq!(scene.press(CtrlC, false), CloseShellDraft);
    scene.interrupter().press(CtrlC, false);

    assert_eq!(scene.composer.borrow().draft_kind(), DraftKind::Prompt);
    assert!(!scene.ui.borrow().select(|state| exit_armed(
        state,
        scene.now + Duration::from_millis(20),
        scene.composer.borrow().draft()
    )));
    assert_eq!(scene.press(CtrlC, false), ArmExit);
}

#[test]
fn closing_a_shell_draft_ends_an_exit_confirmation_that_was_open() {
    let scene = shell_drafting(Scene::over(settled()).armed(), "");

    scene.interrupter().press(Esc, false);

    assert_eq!(scene.press(CtrlC, false), ArmExit, "not Exit");
}

#[test]
fn a_prompt_on_screen_is_interrupted_before_the_shell_draft_closes() {
    let scene = shell_drafting(Scene::over(approving()), "ls");

    assert_eq!(scene.press(Esc, true), CancelTurn(scene.root_id()));
}

#[test]
fn a_shell_draft_awaiting_its_submission_is_not_closed_but_cancels_the_work() {
    let scene = shell_drafting(Scene::over(settled()).awaiting(), "ls");

    assert_eq!(scene.press(Esc, false), CancelWork);
    assert_eq!(scene.press(CtrlC, false), CancelWork);
}

/// A Scene viewing a Subagent the root lists, with that agent's draft shown, as the Runtime's
/// focus step leaves it.
fn viewing_a_subagent(mut scene: Scene) -> (Scene, uuid::Uuid) {
    let child =
        test_support::child_with_outcome(scene.agent.borrow().root().unwrap(), "general", None);
    let id = child.id();
    scene._live.edit(|root| root.live_mut().put_child(child));
    scene.agent.borrow_mut().drain_inbound();
    scene.agent.borrow_mut().pin_root();
    scene.agent.borrow_mut().observe_children();
    scene.ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
    scene.composer.borrow_mut().view(Some(id));
    (scene, id)
}

#[test]
fn in_a_subagents_view_ctrl_c_stops_it_and_esc_returns_to_main_whatever_main_is_doing() {
    for (name, scene) in [
        ("an idle main", Scene::over(settled())),
        ("streaming work", Scene::over(streaming())),
        ("a draft", Scene::over(settled()).drafting("keep")),
        ("an awaiting submission", Scene::over(settled()).awaiting()),
    ] {
        let (scene, viewed) = viewing_a_subagent(scene);

        assert_eq!(scene.press(CtrlC, false), CancelViewed(viewed), "{name}");
        assert_eq!(scene.press(Esc, false), LeaveView, "{name}");
    }
}

#[test]
fn in_a_subagents_view_ctrl_c_clears_that_agents_draft_before_it_stops_the_agent() {
    let (scene, viewed) = viewing_a_subagent(Scene::over(settled()));
    let scene = scene.drafting("text");
    assert_eq!(scene.press(Esc, false), LeaveView);
    assert_eq!(scene.press(CtrlC, false), ClearDraft);

    scene.interrupter().press(CtrlC, false);

    assert!(scene.composer.borrow().draft().is_empty());
    assert_eq!(scene.press(CtrlC, false), CancelViewed(viewed));
}

#[test]
fn in_a_subagents_view_a_shell_draft_closes_first_and_the_next_press_acts_on_its_text_or_the_view()
{
    for (source, then) in [(Esc, LeaveView), (CtrlC, ClearDraft)] {
        let (scene, _) = viewing_a_subagent(Scene::over(settled()));
        let scene = shell_drafting(scene, "ls");

        assert_eq!(scene.press(source, false), CloseShellDraft);
        scene.interrupter().press(source, false);

        assert_eq!(scene.composer.borrow().draft_kind(), DraftKind::Prompt);
        assert_eq!(scene.composer.borrow().draft().to_string(), "ls", "kept");
        assert_eq!(scene.press(source, false), then);
    }
}

#[test]
fn in_a_subagents_view_a_prompt_on_screen_is_interrupted_first_and_the_exit_never_arms() {
    let (scene, _) = viewing_a_subagent(Scene::over(approving()));
    assert_eq!(scene.press(Esc, true), CancelTurn(scene.root_id()));

    let (scene, _) = viewing_a_subagent(Scene::over(settled()));
    assert!(!matches!(scene.press(CtrlC, false), ArmExit | Exit));
}

#[test]
fn carrying_out_the_view_interrupts_stops_only_the_viewed_subagent_or_returns_to_main() {
    let (mut scene, viewed) = viewing_a_subagent(Scene::over(settled()));

    scene.interrupter().press(CtrlC, false);
    let requests = scene.requests();
    assert!(
        matches!(requests.as_slice(), [(to, Action::Cancel { .. })] if *to == viewed),
        "{requests:?}"
    );
    assert_eq!(
        scene.ui.borrow().select(inspected),
        Some(viewed),
        "still viewing"
    );

    scene.interrupter().press(Esc, false);
    assert_eq!(scene.ui.borrow().select(inspected), None);
    assert!(scene.requests().is_empty());
}

/// An idle main with a finished child's result on its way to the model.
fn delivering() -> Scene {
    let mut scene = Scene::over(settled());
    let root = scene.agent.borrow().root().unwrap().clone();
    let outcome = RunOutcome::Completed {
        response: "done".into(),
    };
    let child = test_support::child_with_outcome(&root, "general", Some(outcome));
    scene._live.edit(|root| {
        assert!(apply_certain_decider(root, |s| s.import_child_result(&child)));
        apply_certain_decider(root, |s| s.select_child_results());
    });
    scene.agent.borrow_mut().drain_inbound();
    scene.agent.borrow_mut().pin_root();
    scene
}

/// The scene with its root's call held by a Provider Pause. The time to send it again has passed,
/// so this also covers a call that is being sent again.
fn paused(scene: Scene) -> Scene {
    let mut scene = scene;
    scene
        ._live
        .live_change(LiveChange::ProviderPause(Some(ProviderPause {
            reason: PauseReason::RateLimited,
            retry_at: chrono::DateTime::UNIX_EPOCH,
        })));
    scene.agent.borrow_mut().drain_inbound();
    scene.agent.borrow_mut().pin_root();
    scene
}

#[test]
fn a_delivery_held_by_a_provider_pause_is_active_work_that_esc_and_ctrl_c_cancel() {
    for (source, draft) in [(Esc, ""), (Esc, "keep"), (CtrlC, "")] {
        let mut scene = paused(delivering()).drafting(draft);

        scene.interrupter().press(source, false);

        assert_eq!(
            scene.requests(),
            vec![(
                scene.root_id(),
                miso_ui_store::test_support::cancel_of(scene.agent.borrow().root().unwrap())
            )],
            "{source:?} {draft:?}"
        );
        assert_eq!(&**scene.composer.borrow().draft(), draft);
    }
    assert_eq!(
        paused(delivering()).drafting("keep").press(CtrlC, false),
        ClearDraft
    );
}

#[test]
fn a_delivery_that_was_not_refused_is_no_work_to_cancel() {
    assert_eq!(delivering().press(Esc, false), Nothing);
    assert_eq!(delivering().drafting("keep").press(Esc, false), ClearDraft);
    assert_eq!(delivering().press(CtrlC, false), ArmExit);
}

/// A stopped Daemon runs nothing: the work left on the Session is stale, so Ctrl-C never tries to
/// cancel it, clears the draft instead and reaches the Exit Confirmation on an empty Composer.
#[test]
fn while_the_daemon_is_stopped_ctrl_c_clears_the_draft_then_arms_the_exit_and_never_cancels() {
    let mut scene = Scene::over(streaming()).stopped().drafting("kept");

    assert_eq!(scene.press(CtrlC, false), ClearDraft);
    scene.interrupter().press(CtrlC, false);
    assert_eq!(&**scene.composer.borrow().draft(), "");
    assert!(scene.requests().is_empty(), "no Cancel was sent");

    // An empty Composer arms the Exit Confirmation, and a second press inside the window quits.
    let scene = Scene::over(streaming()).stopped();
    assert_eq!(scene.press(CtrlC, false), ArmExit);
    scene.interrupter().press(CtrlC, false);
    assert!(!scene.ui.borrow().select(quit));
    scene.interrupter().press(CtrlC, false);
    assert!(scene.ui.borrow().select(quit));
    assert!(
        scene._live.wire.reopened().is_empty(),
        "nothing woke a Daemon"
    );
    assert!(scene._live.wire.woken().is_empty());
}

/// Esc on a stopped Daemon cancels no stale work: an empty Composer does nothing, and a draft
/// takes the key as it does on any idle turn.
#[test]
fn while_the_daemon_is_stopped_esc_cancels_no_stale_work() {
    for (draft, expected) in [("", Nothing), ("kept", ClearDraft)] {
        let mut scene = Scene::over(streaming()).stopped().drafting(draft);

        assert_eq!(scene.press(Esc, false), expected, "{draft:?}");
        scene.interrupter().press(Esc, false);
        assert!(scene.requests().is_empty(), "{draft:?}: no Cancel was sent");
    }
}

/// A stopped Daemon runs no Subagent either: Ctrl-C in its view cancels nothing, and clears the
/// child's draft first.
#[test]
fn while_the_daemon_is_stopped_ctrl_c_in_a_subagents_view_cancels_nothing() {
    let mut scene = Scene::over(settled());
    let root = scene.agent.borrow().root().unwrap().clone();
    let child = test_support::child_with_outcome(&root, "general", None);
    let child_id = child.id();
    scene._live.edit(|root| root.live_mut().put_child(child));
    scene.agent.borrow_mut().drain_inbound();
    scene.agent.borrow_mut().pin_root();
    scene = scene.stopped();
    scene
        .ui
        .borrow_mut()
        .dispatch(UiAction::Inspect(Some(child_id)));
    scene.composer.borrow_mut().view(Some(child_id));
    scene.composer.borrow_mut().edit("kept", "kept".len());

    assert_eq!(scene.press(CtrlC, false), ClearDraft);
    scene.interrupter().press(CtrlC, false);
    assert_eq!(&**scene.composer.borrow().draft(), "");
    assert!(scene.requests().is_empty(), "no Cancel went to the child");
}

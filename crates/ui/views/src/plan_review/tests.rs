use super::*;
use crate::prompt::test_support::{self, advance, shows};
use crate::prompt::{Clock, HELD_KEY_DWELL};
use miso_core::protocol::{Action, Reply};
use miso_core::types::{
    PlanReview, Session, apply_certain_decider, apply_decider, apply_start_assistant_turn,
};
use miso_ui_store::agent::{PromptFailure, WaitingKind};
use miso_ui_store::test_support::{ActionReceiver, LiveFixture};
use miso_ui_store::turn::TurnAction;
use miso_ui_store::ui::UiAction;
use ratatui::buffer::Buffer;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tuirealm::event::{Key, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use uuid::Uuid;

mod keys;
mod layout;
mod state;

const PATH: &str = "/tmp/plans/plan.md";

/// `# Plan`, `rows` numbered items and `The end`.
fn plan(rows: usize) -> String {
    let items: String = (1..=rows).map(|i| format!("- step {i}\n")).collect();
    format!("# Plan\n\n{items}\nThe end")
}

fn pending(path: &str, markdown: &str) -> Session {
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
            path: path.into(),
            markdown: markdown.into(),
        })
    })
    .unwrap();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    session
}

struct Rig {
    live: LiveFixture,
    commands: ActionReceiver,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    now: Arc<Mutex<Instant>>,
    view: PlanReviewView,
    session: Session,
}

impl Rig {
    fn new() -> Self {
        Self::with(PATH, &plan(80))
    }

    fn with(path: &str, markdown: &str) -> Self {
        let live = LiveFixture::new();
        let commands = live.receiver();
        let agent = Shared::new(live.store());
        let ui = Shared::<UiStore>::default();
        let (clock, now): (Clock, _) = test_support::test_clock();
        let view = PlanReviewView::new(agent.clone(), ui.clone(), clock);
        let mut rig = Self {
            live,
            commands,
            agent,
            ui,
            now,
            view,
            session: pending(path, markdown),
        };
        rig.publish();
        rig
    }

    /// Drawn at 80x20 with the dwell passed.
    fn ready() -> Self {
        let mut rig = Self::new();
        rig.arm();
        rig
    }

    fn publish(&mut self) {
        self.live.seat_on(&self.session);
        let mut store = self.agent.borrow_mut();
        store.drain_inbound();
        store.pin_root();
        store.observe_prompts();
        assert_eq!(
            miso_ui_store::agent::waiting_kind(store.state()),
            Some(WaitingKind::PlanReview)
        );
    }

    /// Replaces the review with a new one, as a Refresh or a changed file does.
    fn replace(&mut self, path: &str, markdown: &str) {
        let mut review = self.session.plan_review().unwrap().clone();
        review.review_id = Uuid::new_v4();
        review.path = path.into();
        review.markdown = markdown.into();
        apply_decider(&mut self.session, |s| s.request_plan_review(review)).unwrap();
        self.publish();
    }

    fn buffer(&mut self, width: u16, height: u16) -> Buffer {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| self.view.view(f, f.area())).unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen(&mut self, width: u16, height: u16) -> Vec<String> {
        test_support::rows(width, height, |f| self.view.view(f, f.area()))
    }

    fn draw(&mut self) -> Vec<String> {
        self.screen(80, 20)
    }

    fn wait(&mut self) {
        advance(&self.now, HELD_KEY_DWELL);
    }

    fn arm(&mut self) {
        self.draw();
        self.wait();
    }

    /// A key as the app delivers it: the frame after it is drawn.
    fn press_with(&mut self, code: Key, modifiers: KeyModifiers) {
        self.view.on(&Event::Keyboard(KeyEvent { code, modifiers }));
        self.draw();
    }

    fn press(&mut self, code: Key) {
        self.press_with(code, KeyModifiers::NONE);
    }

    fn shift_tab(&mut self) {
        self.press_with(Key::BackTab, KeyModifiers::SHIFT);
    }

    fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.press(Key::Char(ch));
        }
    }

    fn paste(&mut self, text: &str) {
        self.view.on(&Event::Paste(text.into()));
        self.draw();
    }

    /// Types `text` on Revise and leaves the highlight on the choice `row` down from Approve.
    fn typed_then_on(text: &str, row: usize) -> Self {
        let mut rig = Self::ready();
        rig.press(Key::Down);
        rig.press(Key::Down);
        rig.type_text(text);
        for _ in row..2 {
            rig.press(Key::Up);
        }
        rig.wait();
        rig
    }

    fn wheel(&mut self, kind: MouseEventKind) {
        self.view.on(&Event::Mouse(MouseEvent {
            kind,
            modifiers: KeyModifiers::NONE,
            column: 1,
            row: 1,
        }));
        self.draw();
    }

    /// The decision sent since the last call, for the review on screen.
    #[track_caller]
    fn sent(&mut self) -> Option<PlanDecision> {
        let Action::PlanDecision {
            session_id,
            review_id,
            decision,
        } = self.commands.try_recv().ok()?
        else {
            panic!("expected a plan decision")
        };
        assert_eq!(session_id, self.session.id());
        assert_eq!(review_id, self.session.plan_review().unwrap().review_id);
        assert!(self.commands.try_recv().is_err(), "sent twice");
        Some(decision)
    }

    /// The Agent accepts the decision sent last, as the reply step reports it.
    fn accept(&mut self) {
        let id = self.commands.last_request_id().unwrap();
        self.commands.reply_to(
            id,
            Reply::Accepted {
                seqs: std::ops::RangeInclusive::new(1, 0),
                outcome: None,
            },
        );
        let mut store = self.agent.borrow_mut();
        store.drain_inbound();
        assert!(store.drain_replies().review_accepted);
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::ReviewAccepted));
    }

    /// The Agent fails the decision sent last, as the reply step reports it.
    fn fail(&mut self, reason: &str) {
        let id = self.commands.last_request_id().unwrap();
        self.commands.reply_to(
            id,
            Reply::Failed {
                message: reason.into(),
            },
        );
        let mut store = self.agent.borrow_mut();
        store.drain_inbound();
        let failures = store.drain_replies().prompt_failures;
        assert!(matches!(
            failures.as_slice(),
            [PromptFailure::PlanReview { .. }]
        ));
        store.reopen_prompts(&failures);
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::ReviewFailed(reason.into())));
    }
}

fn note(text: &str) -> Option<ApprovalNote> {
    ApprovalNote::parse(text).ok()
}

fn approve(context: BuildContext, text: &str) -> PlanDecision {
    PlanDecision::Approve {
        context,
        note: note(text),
    }
}

fn revise(text: &str) -> PlanDecision {
    PlanDecision::Revise(ApprovalNote::parse(text).unwrap())
}

/// The row that starts the highlighted choice.
#[track_caller]
fn highlighted(screen: &[String]) -> &str {
    screen
        .iter()
        .find(|row| row.starts_with('❯'))
        .unwrap_or_else(|| panic!("no highlight: {screen:#?}"))
}

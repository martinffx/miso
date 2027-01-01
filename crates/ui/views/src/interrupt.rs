//! The interrupt order, shared by every View that has the keys.

use crate::prompt::Clock;
use miso_core::protocol::Decision;
use miso_core::types::ItemId;
use miso_ui_store::agent::{
    ItemState, Owner, PromptHead, agent_error, agent_gone, awaiting, prompt_head, waiting_kind,
};
use miso_ui_store::composer::DraftKind;
use miso_ui_store::screen;
use miso_ui_store::turn::{
    SessionTurn, SessionTurnMemo, TurnAction, TurnState, TurnSummary, selected_turn, write_turn,
};
use miso_ui_store::ui::{UiAction, exit_armed};
use miso_ui_store::{AgentStore, ComposerStore, Shared, UiStore};
use std::time::Instant;

/// Which key asked to interrupt. Only Ctrl-C may open or confirm the Exit Confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptSource {
    CtrlC,
    Esc,
}

/// What an interrupt does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum InterruptAction {
    Nothing,
    CancelTurn(uuid::Uuid),
    DenyCalls(Vec<ItemId>),
    CancelWork,
    /// Closes the open Shell Draft, keeping its text as a prompt draft.
    CloseShellDraft,
    /// Stops the Subagent in view, and only it.
    CancelViewed(uuid::Uuid),
    /// Returns from the Subagent in view to main, leaving its draft where it is.
    LeaveView,
    ClearDraft,
    ArmExit,
    Exit,
}

/// One press of an interrupt key.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Press {
    pub source: InterruptSource,
    pub prompt_drawn: bool,
    pub now: Instant,
}

/// What an interrupt does while the approval or question of `head` is on screen; `None` when the
/// key is not the prompt's and means what the composer's interrupt means. A prompt that
/// has the keyboard but was never `drawn` did not get this key on purpose, so it is not the
/// prompt's. A question is never interrupted: its own Esc declines it.
fn prompt_interrupt(head: Option<&PromptHead>, drawn: bool) -> Option<InterruptAction> {
    let head = head.filter(|_| drawn)?;
    if !head.external.is_empty() {
        let (Owner::Child(id) | Owner::Root(id)) = head.owner;
        return Some(
            if head
                .external
                .iter()
                .any(|(_, state)| *state == ItemState::Open)
            {
                match head.owner {
                    Owner::Child(_) => InterruptAction::CancelViewed(id),
                    Owner::Root(_) => InterruptAction::CancelTurn(id),
                }
            } else {
                InterruptAction::Nothing
            },
        );
    }
    // Every call of a child is already decided and its decisions are on their way: a repeated
    // Esc must neither send them again nor fall through and cancel the root's turn.
    if matches!(head.owner, Owner::Child(_))
        && head.has_sent()
        && !head
            .calls
            .iter()
            .any(|(_, state)| *state == ItemState::Open)
    {
        return Some(InterruptAction::Nothing);
    }
    if head.calls.is_empty() {
        return None;
    }
    Some(match head.owner {
        Owner::Root(session_id) => InterruptAction::CancelTurn(session_id),
        // A child's prompt: deny every waiting call rather than cancelling the child.
        // Stopping a child remains available only from its own view (Ctrl-C there).
        Owner::Child(_) => InterruptAction::DenyCalls(
            head.calls
                .iter()
                .filter(|(_, state)| *state == ItemState::Open)
                .map(|(call, _)| call.tool_item_id)
                .collect(),
        ),
    })
}

/// Whether a Ctrl-C already sent the open turn on screen a Cancel that has not landed: the
/// Interrupted hold names that turn, so a hold left from another turn is not this one's.
fn cancel_outstanding(agent: &AgentStore, ui: &UiStore) -> bool {
    ui.select(|state| state.turn.hold)
        .is_some_and(|held| held == TurnState::hold_ordinal(agent.root()))
}

/// The Exit Confirmation step: a press inside its window quits, outside it opens the window.
fn exit_action(ui: &UiStore, composer: &ComposerStore, now: Instant) -> InterruptAction {
    if ui.select(|state| exit_armed(state, now, composer.draft())) {
        InterruptAction::Exit
    } else {
        InterruptAction::ArmExit
    }
}

/// What a key the prompt took does. A drawn root approval's Ctrl-C cancels its turn once; while
/// that Cancel has not landed a further Ctrl-C opens the Exit Confirmation, so a prompt whose
/// Cancel never lands cannot keep Miso open. Esc, a child's prompt and a question never reach the
/// Exit Confirmation.
fn prompt_keeps(
    action: InterruptAction,
    agent: &AgentStore,
    ui: &UiStore,
    composer: &ComposerStore,
    press: Press,
) -> InterruptAction {
    let cancels = matches!(action, InterruptAction::CancelTurn(_));
    if cancels && press.source == InterruptSource::CtrlC && cancel_outstanding(agent, ui) {
        return exit_action(ui, composer, press.now);
    }
    action
}

/// What `press` does, in order: the prompt on screen (a prompt not yet drawn acts like the
/// Composer), an open Shell Draft (not while its submission awaits an answer: that is active
/// work), then for Ctrl-C the draft. In a Subagent's view Ctrl-C then stops it and Esc returns to
/// main, whatever its work. In main: active work, the draft (for Esc), then the Exit
/// Confirmation, which Ctrl-C also reaches while a cancel it sent has not landed, from a drawn
/// root approval too. Esc never opens or confirms it.
pub(crate) fn interrupt_action(
    agent: &AgentStore,
    ui: &UiStore,
    composer: &ComposerStore,
    shown: &TurnSummary,
    press: Press,
) -> InterruptAction {
    let head = prompt_head(agent.state());
    if let Some(action) = prompt_interrupt(head.as_ref(), press.prompt_drawn) {
        return prompt_keeps(action, agent, ui, composer, press);
    }
    let submission_awaits = awaiting(agent.state()).is_some();
    if composer.draft_kind() == DraftKind::Shell && !submission_awaits {
        return InterruptAction::CloseShellDraft;
    }
    let has_draft = !composer.draft().is_empty();
    // While a submission waits, the Composer holds the text it sent.
    if press.source == InterruptSource::CtrlC && has_draft && !submission_awaits {
        return InterruptAction::ClearDraft;
    }
    // A stopped Daemon runs nothing: the work left on the Session is stale, so neither key tries
    // to cancel it. Ctrl-C clears the draft or reaches the Exit Confirmation; Esc does nothing.
    let halted = agent.is_stopped();
    if let Some(viewed) = ui.select(|state| screen::current(agent, state).viewed()) {
        return match press.source {
            // A Subagent of a stopped Daemon cannot be stopped: nothing of it runs.
            InterruptSource::CtrlC if halted => InterruptAction::Nothing,
            InterruptSource::CtrlC => InterruptAction::CancelViewed(viewed),
            InterruptSource::Esc => InterruptAction::LeaveView,
        };
    }
    // A delivery that woke an idle main reads as Idle, yet while a Provider Pause holds its call
    // there is a wait to stop.
    let has_active_work = !halted
        && (submission_awaits
            || agent.root().is_some_and(|session| {
                SessionTurn::of(session).summary.is_active()
                    || session.live().provider_pause().is_some()
            })
            || shown.is_active());
    // While a prompt is on screen Ctrl-C belongs to the prompt or the Composer, so the exit
    // confirmation is not armed here.
    let may_exit = press.source == InterruptSource::CtrlC && waiting_kind(agent.state()).is_none();
    // The Agent may never settle the work, as when its log is broken, so Ctrl-C does not ask twice.
    let already_cancelled = may_exit && cancel_outstanding(agent, ui);
    if has_active_work && !agent_gone(agent.state()) && !already_cancelled {
        InterruptAction::CancelWork
    } else if has_draft && !already_cancelled {
        InterruptAction::ClearDraft
    } else if may_exit {
        exit_action(ui, composer, press.now)
    } else {
        InterruptAction::Nothing
    }
}

/// The components' handle on the interrupt: the stores it reads, and the clock the Exit
/// Confirmation window is read against.
#[derive(Clone)]
pub struct Interrupter {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    turn: Shared<SessionTurnMemo>,
    clock: Clock,
}

impl Interrupter {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        composer: Shared<ComposerStore>,
        turn: Shared<SessionTurnMemo>,
        clock: Clock,
    ) -> Self {
        Self {
            agent,
            ui,
            composer,
            turn,
            clock,
        }
    }

    /// Reads time from `clock` instead of the wall clock.
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// An Interrupter over `agent` and `ui` with an empty draft, for tests of the components that
    /// call it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) -> Self {
        Self::new(
            agent.clone(),
            ui.clone(),
            Shared::new(ComposerStore::new(Default::default())),
            Shared::default(),
            crate::prompt::system_clock(),
        )
    }

    /// Decides what the key means and does it.
    pub fn press(&self, source: InterruptSource, prompt_drawn: bool) {
        let now = (self.clock)();
        let press = Press {
            source,
            prompt_drawn,
            now,
        };
        let shown = selected_turn(&self.agent, &self.ui, &self.turn);
        let action = interrupt_action(
            &self.agent.borrow(),
            &self.ui.borrow(),
            &self.composer.borrow(),
            &shown.summary,
            press,
        );
        self.carry_out(action, now, source);
    }

    fn carry_out(&self, action: InterruptAction, now: Instant, source: InterruptSource) {
        match action {
            InterruptAction::Nothing => {}
            InterruptAction::CancelTurn(session_id) => {
                self.agent.borrow_mut().cancel(Some(session_id));
                // A Ctrl-C names the turn it cancelled in the Interrupted hold, as the Composer's
                // does, so a further Ctrl-C reaches the Exit Confirmation while the Cancel has not
                // landed. Esc cancels again from a clean slate: no hold left by an earlier Ctrl-C,
                // no confirmation open.
                if source == InterruptSource::CtrlC {
                    self.hold_cancelled_turn();
                } else {
                    self.ui
                        .borrow_mut()
                        .dispatch(UiAction::Turn(TurnAction::Hold(None)));
                    self.ui.borrow_mut().dispatch(UiAction::DisarmExit);
                }
            }
            InterruptAction::DenyCalls(ids) => {
                for id in ids {
                    self.agent
                        .borrow_mut()
                        .decide(id, Decision::Deny { note: None });
                }
            }
            InterruptAction::CancelWork => self.cancel_work(),
            InterruptAction::CancelViewed(child) => {
                self.agent.borrow_mut().cancel(Some(child));
            }
            InterruptAction::LeaveView => self.ui.borrow_mut().dispatch(UiAction::Inspect(None)),
            InterruptAction::CloseShellDraft => {
                self.composer.borrow_mut().close_shell();
                self.ui.borrow_mut().dispatch(UiAction::DisarmExit);
            }
            InterruptAction::ClearDraft => self.composer.borrow_mut().clear(),
            InterruptAction::ArmExit => {
                let draft = self.composer.borrow().draft().clone();
                self.ui
                    .borrow_mut()
                    .dispatch(UiAction::ArmExit { at: now, draft });
            }
            InterruptAction::Exit => self.ui.borrow_mut().dispatch(UiAction::Quit(true)),
        }
    }

    /// Cancels the work and shows the interruption until the Session catches up with it. With the
    /// Agent gone by the time the Cancel is sent, the error shows instead.
    fn cancel_work(&self) {
        self.agent.borrow_mut().cancel(None);
        if agent_error(self.agent.borrow().state()).is_some() {
            return;
        }
        self.hold_cancelled_turn();
    }

    /// Names the cancelled turn in the Interrupted hold and shows the interruption, so a further
    /// Ctrl-C reaches the Exit Confirmation while the Cancel has not landed. A confirmation opened
    /// before this Cancel goes: it was for other work.
    fn hold_cancelled_turn(&self) {
        let ordinal = TurnState::hold_ordinal(self.agent.borrow().root());
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Hold(Some(ordinal))));
        write_turn(&self.agent, &self.ui, TurnSummary::Interrupted);
        self.ui.borrow_mut().dispatch(UiAction::DisarmExit);
    }
}

#[cfg(test)]
mod tests;

//! The interrupt order, shared by every component that has the keys.

use crate::agent::protocol::Decision;
use crate::agent::types::ItemId;
use crate::ui::realm::components::prompt::Clock;
use crate::ui::store::agent::{
    ItemState, Owner, PromptHead, agent_error, agent_gone, awaiting, prompt_head, waiting_kind,
};
use crate::ui::store::composer::DraftKind;
use crate::ui::store::screen;
use crate::ui::store::turn::{
    SessionTurn, SessionTurnMemo, TurnAction, TurnState, TurnSummary, selected_turn, write_turn,
};
use crate::ui::store::ui::{UiAction, exit_armed};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use std::time::Instant;

/// Which key asked to interrupt. Only Ctrl-C may open or confirm the Exit Confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterruptSource {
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

/// What `press` does, in order: the prompt on screen (a prompt not yet drawn acts like the
/// Composer), an open Shell Draft (not while its submission awaits an answer: that is active
/// work), then in a Subagent's view Ctrl-C stops it and Esc returns to main, whatever its work
/// or draft. In main: active work, the draft, then the Exit Confirmation.
pub(crate) fn interrupt_action(
    agent: &AgentStore,
    ui: &UiStore,
    composer: &ComposerStore,
    shown: &TurnSummary,
    press: Press,
) -> InterruptAction {
    let head = prompt_head(agent.state());
    if let Some(action) = prompt_interrupt(head.as_ref(), press.prompt_drawn) {
        return action;
    }
    let submission_awaits = awaiting(agent.state()).is_some();
    if composer.draft_kind() == DraftKind::Shell && !submission_awaits {
        return InterruptAction::CloseShellDraft;
    }
    if let Some(viewed) = ui.select(|state| screen::current(agent, state).viewed()) {
        return match press.source {
            InterruptSource::CtrlC => InterruptAction::CancelViewed(viewed),
            InterruptSource::Esc => InterruptAction::LeaveView,
        };
    }
    let has_active_work = submission_awaits
        || agent
            .root()
            .is_some_and(|session| SessionTurn::of(session).summary.is_active())
        || shown.is_active();
    if has_active_work && !agent_gone(agent.state()) {
        InterruptAction::CancelWork
    } else if !composer.draft().is_empty() {
        InterruptAction::ClearDraft
    } else if press.source == InterruptSource::CtrlC && waiting_kind(agent.state()).is_none() {
        // While a prompt is on screen Ctrl-C belongs to the prompt or the Composer, so the exit
        // confirmation is not armed here.
        if ui.select(|state| exit_armed(state, press.now, composer.draft())) {
            InterruptAction::Exit
        } else {
            InterruptAction::ArmExit
        }
    } else {
        InterruptAction::Nothing
    }
}

/// The components' handle on the interrupt: the stores it reads, and the clock the Exit
/// Confirmation window is read against.
#[derive(Clone)]
pub(crate) struct Interrupter {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    turn: Shared<SessionTurnMemo>,
    clock: Clock,
}

impl Interrupter {
    pub(crate) fn new(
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
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// An Interrupter over `agent` and `ui` with an empty draft, for tests of the components that
    /// call it.
    #[cfg(test)]
    pub(crate) fn for_test(agent: &Shared<AgentStore>, ui: &Shared<UiStore>) -> Self {
        Self::new(
            agent.clone(),
            ui.clone(),
            Shared::new(ComposerStore::new(Default::default())),
            Shared::default(),
            crate::ui::realm::components::prompt::system_clock(),
        )
    }

    /// Decides what the key means and does it.
    pub(crate) fn press(&self, source: InterruptSource, prompt_drawn: bool) {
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
        self.carry_out(action, now);
    }

    fn carry_out(&self, action: InterruptAction, now: Instant) {
        match action {
            InterruptAction::Nothing => {}
            InterruptAction::CancelTurn(session_id) => {
                self.agent.borrow_mut().cancel(Some(session_id));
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

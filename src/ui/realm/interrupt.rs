//! The interrupt order, shared by every component that has the keys.

use crate::agent::protocol::Decision;
use crate::agent::types::ItemId;
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::prompts::{self, Interrupt};
use crate::ui::realm::steps;
use crate::ui::store::agent::{agent_error, agent_gone, awaiting, prompt_head};
use crate::ui::store::screen::waiting_prompt;
use crate::ui::store::turn::{
    SessionTurn, SessionTurnMemo, ShownTurn, TurnAction, TurnState, TurnSummary, shown_turn,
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

/// What `press` does, in order: the prompt on screen (a prompt not yet drawn acts like the
/// Composer), active work, the draft, then the Exit Confirmation.
pub(crate) fn interrupt_action(
    agent: &AgentStore,
    ui: &UiStore,
    composer: &ComposerStore,
    shown: &ShownTurn,
    press: Press,
) -> InterruptAction {
    let head = prompt_head(agent.state());
    match prompts::interrupt(head.as_ref(), press.prompt_drawn) {
        Interrupt::NotMine => {}
        Interrupt::Handled => return InterruptAction::Nothing,
        Interrupt::Cancel(session_id) => return InterruptAction::CancelTurn(session_id),
        Interrupt::Deny(ids) => return InterruptAction::DenyCalls(ids),
    }
    let active = |summary: &TurnSummary| {
        matches!(
            summary,
            TurnSummary::Streaming | TurnSummary::AwaitingToolResponse
        )
    };
    let has_active_work = awaiting(agent.state()).is_some()
        || agent
            .root()
            .is_some_and(|session| active(&SessionTurn::of(session).summary))
        || active(&shown.summary);
    if has_active_work && !agent_gone(agent.state()) {
        InterruptAction::CancelWork
    } else if !composer.draft().is_empty() {
        InterruptAction::ClearDraft
    } else if press.source == InterruptSource::CtrlC && waiting_prompt(head.as_ref()).is_none() {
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
        let shown = self.ui.borrow().select(|state| {
            shown_turn(
                &self.agent.borrow(),
                &state.turn,
                &mut self.turn.borrow_mut(),
            )
        });
        let action = interrupt_action(
            &self.agent.borrow(),
            &self.ui.borrow(),
            &self.composer.borrow(),
            &shown,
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
        steps::write_turn(&self.agent, &self.ui, TurnSummary::Interrupted);
        self.ui.borrow_mut().dispatch(UiAction::DisarmExit);
    }
}

#[cfg(test)]
mod tests;

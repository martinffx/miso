//! Sending a submission to the Agent, shared by the Composer and the Picker.

use crate::ui::realm::components::activity::activity_props;
use crate::ui::realm::types::SubmissionSource;
use crate::ui::store::agent::{agent_gone, composer_free};
use crate::ui::store::turn::{SessionTurnMemo, TurnAction, TurnSummary, write_turn};
use crate::ui::store::ui::UiAction;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::Activity;

/// Sends `text` to the Agent unchanged and records the submission as awaiting its answer. The
/// Agent owns what the text means and whether it is acceptable (blank, oversized, blocked
/// Skill). A submission already awaiting, or an approval or question on screen, sends nothing;
/// a new one supersedes an earlier interruption or error and the notice; with the Agent gone,
/// `/quit` is the one built-in the UI can honour. True when it was sent.
pub(crate) fn send_submission(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    turn: &Shared<SessionTurnMemo>,
    text: String,
    source: SubmissionSource,
) -> bool {
    if !composer_free(agent.borrow().state()) {
        return false;
    }
    ui.borrow_mut().dispatch(UiAction::DisarmExit);
    if matches!(
        activity_props(agent, ui, turn).activity(),
        Activity::Interrupted | Activity::Error
    ) {
        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Hold(None)));
        write_turn(agent, ui, TurnSummary::Idle);
    }
    let is_quit = crate::command::registry::is_quit(&text);
    let gone = agent_gone(agent.borrow().state());
    if (gone && is_quit) || agent.borrow_mut().submit(text, source).is_none() {
        if is_quit {
            ui.borrow_mut().dispatch(UiAction::Quit(true));
        }
        return false;
    }
    ui.borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Notice(None)));
    true
}

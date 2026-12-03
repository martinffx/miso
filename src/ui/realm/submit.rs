//! Sending a submission to the Agent, shared by the Composer and the Picker. Built-ins that only
//! open UI resolve here and send nothing.

use crate::command::registry::{RecognizedSlash, SlashCommandId, recognize};
use crate::ui::realm::components::activity::activity_props;
use crate::ui::realm::types::SubmissionSource;
use crate::ui::store::agent::{agent_gone, composer_free};
use crate::ui::store::turn::{SessionTurnMemo, TurnAction, TurnSummary, write_turn};
use crate::ui::store::ui::{PickerRequest, UiAction, permissions_open};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use crate::ui::views::Activity;

/// What a built-in that only opens UI opens.
enum LocalBuiltin {
    Picker(PickerRequest),
    Permissions,
}

/// The UI a pure-UI built-in opens, or `None` for anything the Agent acts on, including a
/// built-in with arguments, which the Agent refuses.
fn local_builtin(text: &str) -> Option<LocalBuiltin> {
    use LocalBuiltin::{Permissions, Picker};
    match recognize(text) {
        RecognizedSlash::Empty => Some(Picker(PickerRequest::Commands)),
        RecognizedSlash::Command(resolved) if resolved.args.trim().is_empty() => {
            match resolved.command.id {
                SlashCommandId::Help => Some(Picker(PickerRequest::Help)),
                SlashCommandId::Model => Some(Picker(PickerRequest::Models)),
                SlashCommandId::Theme => Some(Picker(PickerRequest::Themes)),
                SlashCommandId::Mode => Some(Picker(PickerRequest::Modes)),
                SlashCommandId::Agents => Some(Picker(PickerRequest::Agents)),
                SlashCommandId::Permissions => Some(Permissions),
                SlashCommandId::Provider
                | SlashCommandId::Config
                | SlashCommandId::Clear
                | SlashCommandId::Quit => None,
            }
        }
        _ => None,
    }
}

/// Sends `text` to the Agent unchanged and records the submission as awaiting its answer. The
/// Agent owns what the text means and whether it is acceptable (blank, oversized, blocked
/// Skill). A pure-UI built-in opens its picker or panel at once and sends nothing: the draft
/// settles as an accepted one would. A submission already awaiting, or an approval or question
/// on screen, does neither; a new one supersedes an earlier interruption or error and the
/// notice (a pure-UI built-in dismisses an Agent error until a new one arrives); with the Agent gone, `/quit` is the one built-in that needs no Agent. True when it
/// was sent or opened.
pub(crate) fn send_submission(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    turn: &Shared<SessionTurnMemo>,
    composer: &Shared<ComposerStore>,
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
    if let Some(local) = local_builtin(&text) {
        // The error the Agent left on its Session was dismissed with the rest of the display: it
        // is not shown again while the Session carries it.
        let error = agent
            .borrow()
            .select(|session| session.live().error().cloned());
        if let Some(error) = error.flatten() {
            ui.borrow_mut()
                .dispatch(UiAction::Turn(TurnAction::ErrorDismissed(error)));
        }
        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Notice(None)));
        if let SubmissionSource::Composer { draft } = &source {
            composer.borrow_mut().settle(draft);
        }
        open_local(ui, local);
        return true;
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

fn open_local(ui: &Shared<UiStore>, local: LocalBuiltin) {
    match local {
        LocalBuiltin::Picker(request) => ui.borrow_mut().dispatch(UiAction::OpenPicker(request)),
        LocalBuiltin::Permissions => {
            if !ui.borrow().select(permissions_open) {
                ui.borrow_mut().dispatch(UiAction::ClosePicker);
                ui.borrow_mut().dispatch(UiAction::OpenPermissions);
            }
        }
    }
}

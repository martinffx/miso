//! Sending a submission to the Agent, shared by the Composer and the Picker. Built-ins that only
//! open UI resolve here and send nothing.

use crate::command::registry::{RecognizedSlash, SlashCommandId, recognize};
use crate::ui::realm::components::activity::activity_props;
use crate::ui::store::agent::SubmissionSource;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Action;
    use crate::ui::store::agent::{AGENT_COMMAND_CHANNEL_CLOSED_ERROR, awaiting};
    use crate::ui::store::ui::{PickerKind, picker_open, quit};

    struct Stores {
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        turn: Shared<SessionTurnMemo>,
        composer: Shared<ComposerStore>,
    }

    fn stores() -> (Stores, crate::ui::store::test_support::ActionReceiver) {
        let (tx, rx) = crate::ui::store::test_support::command_channel();
        let stores = Stores {
            agent: Shared::new(AgentStore::detached().with_sink(tx)),
            ui: Shared::default(),
            turn: Shared::default(),
            composer: Shared::new(ComposerStore::new(std::sync::Arc::default())),
        };
        (stores, rx)
    }

    fn send(stores: &Stores, text: &str) -> bool {
        send_submission(
            &stores.agent,
            &stores.ui,
            &stores.turn,
            &stores.composer,
            text.to_string(),
            SubmissionSource::Composer { draft: text.into() },
        )
    }

    #[test]
    fn the_text_is_sent_unchanged_and_awaits_the_answer() {
        let (stores, mut rx) = stores();

        assert!(send(&stores, "/unknown"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer { text, .. } if text == "/unknown"
        ));
        assert!(awaiting(stores.agent.borrow().state()).is_some());
        assert!(!stores.ui.borrow().select(quit));
    }

    #[test]
    fn a_closed_channel_sends_nothing_awaits_nothing_and_says_so() {
        let (stores, rx) = stores();
        drop(rx);

        assert!(!send(&stores, "hello"));

        assert!(awaiting(stores.agent.borrow().state()).is_none());
        assert!(!stores.ui.borrow().select(quit));
        let props = activity_props(&stores.agent, &stores.ui, &stores.turn);
        assert_eq!(
            props.text(),
            format!("error: {AGENT_COMMAND_CHANNEL_CLOSED_ERROR}")
        );
    }

    #[test]
    fn quit_quits_locally_when_the_channel_is_closed_or_the_agent_is_gone() {
        let (closed, rx) = stores();
        drop(rx);
        assert!(!send(&closed, "/quit"));
        assert!(closed.ui.borrow().select(quit));

        let (gone, mut rx) = stores();
        gone.agent.borrow_mut().mark_closed();
        assert!(!send(&gone, "/quit"));
        assert!(gone.ui.borrow().select(quit));
        assert!(rx.try_recv().is_err(), "there is no Agent to ask");

        let (gone, _rx) = stores();
        gone.agent.borrow_mut().mark_closed();
        assert!(!send(&gone, "hello"));
        assert!(!gone.ui.borrow().select(quit), "only /quit is honoured");
    }

    #[test]
    fn quit_is_the_agents_to_accept_while_it_is_connected() {
        let (stores, mut rx) = stores();

        assert!(send(&stores, "/quit"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer { .. }
        ));
        assert!(
            !stores.ui.borrow().select(quit),
            "not before the Agent shuts down"
        );
    }

    #[test]
    fn a_pure_ui_built_in_opens_its_picker_at_once_sends_nothing_and_settles_the_draft() {
        for (text, kind) in [
            ("/help", PickerKind::Help),
            ("/model", PickerKind::Models),
            ("/theme", PickerKind::Themes),
            ("/mode", PickerKind::Modes),
            ("/agents", PickerKind::Agents),
            ("/", PickerKind::Commands),
        ] {
            let (stores, mut rx) = stores();
            stores.composer.borrow_mut().edit(text, text.len());

            assert!(send(&stores, text), "{text}");

            assert!(rx.try_recv().is_err(), "{text}: no request is sent");
            assert_eq!(stores.ui.borrow().select(picker_open), Some(kind), "{text}");
            assert!(awaiting(stores.agent.borrow().state()).is_none(), "{text}");
            assert_eq!(
                stores.composer.borrow().draft().to_string(),
                "",
                "{text}: the draft settled"
            );
        }
    }

    #[test]
    fn permissions_opens_its_panel_at_once_and_sends_nothing() {
        let (stores, mut rx) = stores();

        assert!(send(&stores, "/permissions"));

        assert!(stores.ui.borrow().select(permissions_open));
        assert!(rx.try_recv().is_err(), "no request is sent");
    }

    #[test]
    fn a_built_in_run_from_a_picker_opens_without_touching_the_draft() {
        let (stores, mut rx) = stores();
        stores.composer.borrow_mut().edit("fix the parser", 14);

        assert!(send_submission(
            &stores.agent,
            &stores.ui,
            &stores.turn,
            &stores.composer,
            "/help".into(),
            SubmissionSource::Picker,
        ));

        assert!(rx.try_recv().is_err());
        assert_eq!(
            stores.composer.borrow().draft().to_string(),
            "fix the parser"
        );
        assert_eq!(
            stores.ui.borrow().select(picker_open),
            Some(PickerKind::Help)
        );
    }

    #[test]
    fn built_ins_the_agent_acts_on_and_built_ins_with_arguments_are_sent() {
        for text in ["/provider", "/config", "/clear", "/quit", "/help me"] {
            let (stores, mut rx) = stores();
            stores.composer.borrow_mut().edit(text, text.len());

            assert!(send(&stores, text), "{text}");

            assert!(
                matches!(
                    rx.try_recv().unwrap(),
                    Action::SubmitComposer { text: sent, .. } if sent == text
                ),
                "{text}"
            );
            assert!(awaiting(stores.agent.borrow().state()).is_some(), "{text}");
            assert_eq!(
                stores.composer.borrow().draft().to_string(),
                text,
                "{text}: not settled"
            );
            assert_eq!(stores.ui.borrow().select(picker_open), None, "{text}");
        }
    }
}

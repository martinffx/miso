//! Sending a submission to the Agent, shared by the Composer and the Picker.

use crate::ui::realm::components::activity::activity_props;
use crate::ui::store::agent::SubmissionSource;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;
    use crate::ui::store::agent::{AGENT_COMMAND_CHANNEL_CLOSED_ERROR, awaiting};
    use crate::ui::store::ui::quit;
    use tokio::sync::mpsc::UnboundedReceiver;

    struct Stores {
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        turn: Shared<SessionTurnMemo>,
    }

    fn stores(sink_open: bool) -> (Stores, UnboundedReceiver<Command>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let stores = Stores {
            agent: Shared::new(AgentStore::detached().with_sink(tx)),
            ui: Shared::default(),
            turn: Shared::default(),
        };
        if !sink_open {
            drop(rx);
            return (stores, tokio::sync::mpsc::unbounded_channel().1);
        }
        (stores, rx)
    }

    fn send(stores: &Stores, text: &str) -> bool {
        send_submission(
            &stores.agent,
            &stores.ui,
            &stores.turn,
            text.to_string(),
            SubmissionSource::Composer { draft: text.into() },
        )
    }

    #[test]
    fn the_text_is_sent_unchanged_and_awaits_the_answer() {
        let (stores, mut rx) = stores(true);

        assert!(send(&stores, "/unknown"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Command::SubmitComposer { text, .. } if text == "/unknown"
        ));
        assert!(awaiting(stores.agent.borrow().state()).is_some());
        assert!(!stores.ui.borrow().select(quit));
    }

    #[test]
    fn a_closed_channel_sends_nothing_awaits_nothing_and_says_so() {
        let (stores, _rx) = stores(false);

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
        let (closed, _rx) = stores(false);
        assert!(!send(&closed, "/quit"));
        assert!(closed.ui.borrow().select(quit));

        let (gone, mut rx) = stores(true);
        gone.agent.borrow_mut().mark_closed();
        assert!(!send(&gone, "/quit"));
        assert!(gone.ui.borrow().select(quit));
        assert!(rx.try_recv().is_err(), "there is no Agent to ask");

        let (gone, _rx) = stores(true);
        gone.agent.borrow_mut().mark_closed();
        assert!(!send(&gone, "hello"));
        assert!(!gone.ui.borrow().select(quit), "only /quit is honoured");
    }

    #[test]
    fn quit_is_the_agents_to_accept_while_it_is_connected() {
        let (stores, mut rx) = stores(true);

        assert!(send(&stores, "/quit"));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Command::SubmitComposer { .. }
        ));
        assert!(
            !stores.ui.borrow().select(quit),
            "not before the Agent shuts down"
        );
    }
}

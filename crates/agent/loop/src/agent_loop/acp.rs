//! An external agent owns its tools and context. Each accepted prompt is a whole turn.
use super::{Command, RootClose, Routed, assistant_turns, route_command};
use crate::command::submission::{ResolvedSubmission, resolve_submission};
use miso_core::acp::{AcpClient, Update};
use miso_core::protocol::{Action, AgentError, Builtin, Outcome};
use miso_core::skills::SkillCatalog;
use miso_core::types::{
    InterruptCause, Item, LiveChange, ReasoningItemStatus, Session, UserMessage,
};
use miso_session::LiveSession;
use std::sync::Arc;
use tokio::sync::mpsc;

pub(crate) async fn run(
    mut live: LiveSession,
    mut client: Result<Box<dyn AcpClient>, String>,
    skills: Arc<SkillCatalog>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut close: Option<RootClose>,
) -> Result<(), AgentError> {
    let result = drive(&mut live, &mut client, &skills, &mut commands, &mut close).await;
    commands.close();
    live.finish_request();
    while let Some(command) = commands.recv().await {
        super::answer_drained_command(command, &live, None, None).await;
    }
    if let Ok(client) = client {
        client.close().await;
    }
    let saved = live.close().await;
    if let Some(close) = close.as_mut() {
        close.report_saved(saved.is_ok());
    }
    result
}

async fn drive(
    live: &mut LiveSession,
    client: &mut Result<Box<dyn AcpClient>, String>,
    skills: &SkillCatalog,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    close: &mut Option<RootClose>,
) -> Result<(), AgentError> {
    loop {
        if close.as_mut().is_some_and(|c| c.ready(true, commands)) {
            return Ok(());
        }
        let command = tokio::select! {
            command = commands.recv() => match command {
                Some(command) => command,
                None => return Ok(()),
            },
            () = RootClose::seats_changed(close) => continue,
        };
        let routed = route_command(None, skills, command, live).await;
        let action = match routed {
            Some(Routed::Shutdown) => break,
            Some(Routed::Action(action)) => action,
            _ => {
                live.finish_request();
                continue;
            }
        };
        let agent = match client {
            Ok(agent) => agent,
            Err(reason) => {
                live.fail_request(reason.clone());
                continue;
            }
        };
        let input = submit(live, action, skills)?;
        live.finish_request();
        if let Some(text) = input {
            // The request is one batch. Only after finish_request has released it
            // can the writer confirm the binding and the turn about to leave Miso.
            if let Err(error) = live.last_saved().await {
                live.report_write_failure(&error);
                live.change(|d| d.interrupt_assistant_turn(InterruptCause::ProviderFailure));
                *client = Err("Cannot send an ACP prompt until the Session is saved".into());
                continue;
            }
            match prompt(live, agent.as_mut(), text).await {
                Ok(()) => live.change(assistant_turns::finalize)?,
                Err(error) => {
                    live.change(|d| {
                        d.interrupt_assistant_turn(InterruptCause::ProviderFailure);
                        d.emit(LiveChange::Error(Some(AgentError::Other(error.clone()))));
                    });
                    *client = Err(error);
                }
            }
        }
    }
    Ok(())
}

async fn prompt(
    live: &mut LiveSession,
    agent: &mut dyn AcpClient,
    text: String,
) -> Result<(), String> {
    let (tx, mut rx) = mpsc::channel(32);
    let response = agent.prompt(text, tx);
    tokio::pin!(response);
    let result = loop {
        tokio::select! {
            Some(update) = rx.recv() => publish(live,update)?,
            result = &mut response => break result,
        }
    };
    // A final response can be ready at the same time as the last chunks.
    while let Ok(update) = rx.try_recv() {
        publish(live, update)?;
    }
    result
}

fn publish(live: &mut LiveSession, update: Update) -> Result<(), String> {
    // ACP has no thought-completed message. The next answer or activity ends the thought.
    let last = live
        .session()
        .turns()
        .back()
        .and_then(|turn| turn.as_assistant())
        .and_then(|turn| turn.items().back())
        .map(AsRef::as_ref);
    if !matches!(update, Update::Thought(_))
        && matches!(last,Some(Item::Reasoning(r)) if r.status()==ReasoningItemStatus::Running)
    {
        assistant_turns::complete_reasoning(live, None, vec![], vec![], None)
            .map_err(|error| error.to_string())?;
    }
    let delta = match update {
        Update::Text(text) => live.session().response_text_delta(&text),
        Update::Activity(change) => live.session().external_activity_delta(change),
        Update::Thought(text) => live.session().reasoning_summary_delta(None, &text),
    };
    if let Some(delta) = delta {
        live.stream(delta).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn submit(
    live: &mut LiveSession,
    action: Action,
    skills: &SkillCatalog,
) -> Result<Option<String>, AgentError> {
    let (text, piped) = match action {
        Action::SubmitComposer { text, .. } => (text, None),
        Action::SubmitPiped { text, piped, .. } => (text, Some(piped)),
        _ => {
            live.fail_request("This command is unavailable for an ACP Session");
            return Ok(None);
        }
    };
    let mut message = match resolve_submission(&text, skills) {
        Ok(ResolvedSubmission::UserInput(message)) => message,
        Ok(ResolvedSubmission::Builtin(Builtin::Exit)) => {
            live.record_outcome(Outcome::Exit);
            return Ok(None);
        }
        Ok(ResolvedSubmission::Builtin(_)) => {
            live.fail_request("This command is unavailable for an ACP Session");
            return Ok(None);
        }
        Err(error) => {
            live.record_rejection(error);
            return Ok(None);
        }
    };
    message.piped = piped;
    let input = match &message.piped {
        Some(piped) => format!("{}\n\n{}", message.content, piped.as_str()),
        None => message.content.clone(),
    };
    begin_turn(live, message)?;
    Ok(Some(input))
}

fn begin_turn(live: &mut LiveSession, message: UserMessage) -> Result<(), AgentError> {
    let mut draft = live.draft();
    draft.emit(LiveChange::Error(None));
    let id = draft.apply_decider(|s| s.create_pending_user_turn(message))?;
    draft.apply_decider(|s| s.mark_user_turn_ready(id))?;
    draft.apply_certain_decider(Session::select_ready_user_turns);
    draft.accept_submitting_turn_on_first_provider_event()?;
    live.commit_or_report(draft);
    live.record_outcome(Outcome::UserTurn);
    Ok(())
}

//! An external agent owns its tools and context. Each accepted prompt is a whole turn.
use super::{Command, RootClose, Routed, assistant_turns, route_command};
use crate::command::submission::{ResolvedSubmission, resolve_submission};
use miso_core::acp::{AcpClient, Delegation, PromptEnd, Update};
use miso_core::protocol::{Action, AgentError, Builtin, Outcome, Rejection};
use miso_core::skills::SkillCatalog;
use miso_core::types::{
    InterruptCause, Item, LiveChange, ReasoningItemStatus, Session, UserMessage,
};
use miso_session::LiveSession;
use std::sync::Arc;
use tokio::sync::mpsc;

use super::config_saves::{self, SaveQueue};
use crate::config_owner::ConfigFollow;
use miso_core::config::Setting;
use miso_core::protocol::ProviderStatus;
use miso_core::providers::SharedProviders;

pub(crate) async fn run<P: Send + Sync + 'static>(
    mut live: LiveSession,
    mut client: Result<Box<dyn AcpClient>, String>,
    skills: Arc<SkillCatalog>,
    config: ConfigFollow,
    providers: SharedProviders<P>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut close: Option<RootClose>,
) -> Result<(), AgentError> {
    let mut saves = SaveQueue::new(Some(config));
    let result = drive(
        &mut live,
        &mut client,
        &skills,
        &mut commands,
        &mut close,
        &mut saves,
        &providers,
    )
    .await;
    while saves.unsettled() {
        let _ = saves.next().await;
    }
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

async fn drive<P>(
    live: &mut LiveSession,
    client: &mut Result<Box<dyn AcpClient>, String>,
    skills: &SkillCatalog,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    close: &mut Option<RootClose>,
    saves: &mut SaveQueue,
    providers: &SharedProviders<P>,
) -> Result<(), AgentError> {
    let mut delegation = client.as_mut().ok().and_then(|main| main.take_delegation());
    loop {
        if close.as_mut().is_some_and(|c| c.ready(true, commands)) {
            return Ok(());
        }
        let command = tokio::select! {
            available = delegation_changed(&mut delegation) => {
                show_delegation(live, available);
                continue;
            }
            Some(config) = saves.next() => {
                live.change(|draft| draft.emit(LiveChange::Config(config)));
                continue;
            }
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
        if matches!(action, Action::ExternalPermission { .. }) {
            live.record_rejection(Rejection::NotWaiting);
            live.finish_request();
            continue;
        }
        let save = matches!(action, Action::SetSetting(_));
        match action {
            Action::SetModel(model) | Action::SetSetting(Setting::Model(model)) => {
                let agent = match client {
                    Ok(agent) => agent,
                    Err(reason) => {
                        live.fail_request(reason.clone());
                        continue;
                    }
                };
                let request = if save {
                    let Some(request) = config_saves::request(Setting::Model(model.clone()), live)
                    else {
                        live.finish_request();
                        continue;
                    };
                    Some(request)
                } else {
                    None
                };
                if model.provider() != live.session().settings().model.provider() {
                    live.fail_request("Open a new Session to change ACP profiles");
                    continue;
                }
                if live.session().settings().model != model {
                    if let Err(message) = agent.select_model(model.model()).await {
                        live.fail_request(message);
                        continue;
                    }
                    live.change(|draft| {
                        draft.set_model(model);
                        let mut caps = agent.conversation().capabilities.clone();
                        caps.delegation =
                            delegation.as_ref().is_some_and(|d| *d.available.borrow());
                        draft.emit(LiveChange::RuntimeCapabilities(Some(Arc::new(caps))));
                    });
                }
                if let Some(request) = request {
                    saves.commit(request);
                }
                live.finish_request();
                continue;
            }
            _ => {}
        }
        let Some(message) = resolve_input(live, action, skills, providers) else {
            live.finish_request();
            continue;
        };
        let agent = match client {
            Ok(agent) => agent,
            Err(reason) => {
                live.fail_request(reason.clone());
                continue;
            }
        };
        let text = begin_turn(live, message)?;
        live.finish_request();
        // The request is one batch. Only after finish_request has released it
        // can the writer confirm the binding and the turn about to leave Miso.
        if let Err(error) = live.last_saved().await {
            live.report_write_failure(&error);
            live.change(|d| d.interrupt_assistant_turn(InterruptCause::ProviderFailure));
            *client = Err("Cannot send an ACP prompt until the Session is saved".into());
            continue;
        }
        let result = prompt(
            live,
            agent.as_ref(),
            text,
            skills,
            commands,
            close,
            &mut delegation,
        )
        .await;
        if !live.session().live().external_permissions().is_empty() {
            live.change(|d| d.emit(LiveChange::ExternalPermissions(Arc::default())));
        }
        match result {
            Ok(End::Finished) => live.change(assistant_turns::finalize)?,
            Ok(End::Stopped { shutdown, settled }) => {
                if !settled
                    && let Ok(agent) = std::mem::replace(
                        client,
                        Err("ACP agent did not confirm cancellation. Reopen this Session.".into()),
                    )
                {
                    agent.close().await;
                }
                if shutdown {
                    break;
                }
            }
            Err(error) => {
                live.change(|d| {
                    d.interrupt_assistant_turn(InterruptCause::ProviderFailure);
                    d.emit(LiveChange::Error(Some(AgentError::Other(error.clone()))));
                });
                *client = Err(error);
            }
        }
    }
    Ok(())
}

pub(super) enum End {
    Finished,
    Stopped { shutdown: bool, settled: bool },
}

// A CLI can ignore the offer or list the tool after the prompt has started.
async fn delegation_changed(delegation: &mut Option<Delegation>) -> bool {
    let Some(server) = delegation else {
        return std::future::pending().await;
    };
    if server.available.changed().await.is_err() {
        *delegation = None;
        return false;
    }
    *server.available.borrow_and_update()
}

fn show_delegation(live: &mut LiveSession, available: bool) {
    if let Some(mut caps) = live.session().live().runtime_capabilities().cloned()
        && caps.delegation != available
    {
        Arc::make_mut(&mut caps).delegation = available;
        live.change(|d| d.emit(LiveChange::RuntimeCapabilities(Some(caps))));
    }
}

pub(super) async fn prompt(
    live: &mut LiveSession,
    agent: &dyn AcpClient,
    text: String,
    skills: &SkillCatalog,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    close: &mut Option<RootClose>,
    delegation: &mut Option<Delegation>,
) -> Result<End, String> {
    let (tx, mut rx) = mpsc::channel(32);
    let response = agent.prompt(text, tx);
    tokio::pin!(response);
    let result = loop {
        let parked = !live.session().live().external_permissions().is_empty();
        let shutdown = if parked && close.as_mut().is_some_and(|c| c.ready(true, commands)) {
            true
        } else {
            tokio::select! {
                // Poll the send before an already queued Cancel. Otherwise the stop
                // could reach the CLI before the prompt it names.
                biased;
                result = &mut response => break result,
                cmd = commands.recv() => {
                    let routed = match cmd {
                        Some(cmd) => route_command(None, skills, cmd, live).await,
                        None => Some(Routed::Shutdown),
                    };
                    match routed {
                        Some(Routed::Message(message)) if live.session().delegation().is_some() => {
                            super::child_run::accept_message(live, &message, None)
                                .map_err(|e| e.to_string())?;
                            continue;
                        }
                        Some(Routed::Shutdown) => true,
                        Some(Routed::Action(Action::Cancel { .. })) => false,
                        Some(Routed::Action(Action::ExternalPermission { request_id, option_id })) => {
                            answer(live, agent, request_id, option_id).await;
                            live.finish_request();
                            continue;
                        }
                        Some(Routed::Action(_)) => {
                            live.record_rejection(Rejection::NotIdle);
                            live.finish_request();
                            continue;
                        }
                        _ => {
                            live.finish_request();
                            continue;
                        }
                    }
                },
                () = RootClose::seats_changed(close) => continue,
                available = delegation_changed(delegation) => {
                    show_delegation(live, available);
                    continue;
                }
                Some(update) = rx.recv() => {
                    publish(live, update)?;
                    continue;
                },
            }
        };
        // One Agent handles both the winning decision and the stop. Discard
        // notifications once the turn stops and drain the wire only for reuse.
        rx.close();
        live.change(|draft| {
            draft.emit(LiveChange::ExternalPermissions(Arc::default()));
            draft.interrupt_assistant_turn(InterruptCause::UserStop);
        });
        live.finish_request();
        let settled = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            agent.cancel().await;
            response.await
        })
        .await
        .is_ok_and(|r| r.is_ok());
        return Ok(End::Stopped { shutdown, settled });
    };
    // A final response can be ready at the same time as the last chunks.
    while let Ok(update) = rx.try_recv() {
        publish(live, update)?;
    }
    match result? {
        PromptEnd::Finished => Ok(End::Finished),
        PromptEnd::Cancelled => {
            live.change(|d| d.interrupt_assistant_turn(InterruptCause::UserStop));
            Ok(End::Stopped {
                shutdown: false,
                settled: true,
            })
        }
    }
}

async fn answer(
    live: &mut LiveSession,
    agent: &dyn AcpClient,
    id: miso_core::types::ItemId,
    option: Option<String>,
) {
    let mut pending = live.session().live().external_permissions().clone();
    let Some(index) = pending.iter().position(|request| request.id == id) else {
        live.record_rejection(Rejection::NotWaiting);
        return;
    };
    if !agent.answer(id, option).await {
        live.record_rejection(Rejection::NotWaiting);
        return;
    }
    Arc::make_mut(&mut pending).remove(index);
    live.change(|draft| draft.emit(LiveChange::ExternalPermissions(pending)));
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
        Update::Permission(request) => {
            let mut pending = live.session().live().external_permissions().clone();
            Arc::make_mut(&mut pending).push(request);
            live.change(|draft| draft.emit(LiveChange::ExternalPermissions(pending)));
            return Ok(());
        }
        Update::Text(text) => live.session().response_text_delta(&text),
        Update::Activity(change) => live.session().external_activity_delta(change),
        Update::Thought(text) => live.session().reasoning_summary_delta(None, &text),
    };
    if let Some(delta) = delta {
        live.stream(delta).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn resolve_input<P>(
    live: &mut LiveSession,
    action: Action,
    skills: &SkillCatalog,
    providers: &SharedProviders<P>,
) -> Option<UserMessage> {
    let (text, piped) = match action {
        Action::SubmitComposer { text, .. } => (text, None),
        Action::SubmitPiped { text, piped, .. } => (text, Some(piped)),
        _ => {
            live.fail_request("This command is unavailable for an ACP Session");
            return None;
        }
    };
    let mut message = match resolve_submission(&text, skills) {
        Ok(ResolvedSubmission::UserInput(message)) => message,
        Ok(ResolvedSubmission::Builtin(command @ (Builtin::ChooseModel | Builtin::OpenConfig))) => {
            let current = live.session().settings().model.provider();
            let entries = providers
                .statuses()
                .into_iter()
                .map(|(kind, status)| ProviderStatus {
                    current: kind == current,
                    kind,
                    status,
                })
                .collect();
            live.record_outcome(if matches!(command, Builtin::ChooseModel) {
                Outcome::Providers(entries)
            } else {
                Outcome::Config(entries)
            });
            return None;
        }
        Ok(ResolvedSubmission::Builtin(Builtin::Exit)) => {
            live.record_outcome(Outcome::Exit);
            return None;
        }
        Ok(ResolvedSubmission::Builtin(_)) => {
            live.fail_request("This command is unavailable for an ACP Session");
            return None;
        }
        Err(error) => {
            live.record_rejection(error);
            return None;
        }
    };
    message.piped = piped;
    Some(message)
}

fn begin_turn(live: &mut LiveSession, message: UserMessage) -> Result<String, AgentError> {
    let input = match &message.piped {
        Some(piped) => format!("{}\n\n{}", message.content, piped.as_str()),
        None => message.content.clone(),
    };
    let mut draft = live.draft();
    draft.emit(LiveChange::Error(None));
    let id = draft.apply_decider(|s| s.create_pending_user_turn(message))?;
    draft.apply_decider(|s| s.mark_user_turn_ready(id))?;
    draft.apply_certain_decider(Session::select_ready_user_turns);
    draft.accept_submitting_turn_on_first_provider_event()?;
    live.commit_or_report(draft);
    live.record_outcome(Outcome::UserTurn);
    Ok(input)
}

//! An external agent owns its tools and context. Each accepted prompt is a whole turn.
use super::{Command, RootClose, Routed, assistant_turns, route_command};
use crate::command::submission::{ResolvedSubmission, resolve_submission};
use miso_core::acp::{AcpClient, PromptEnd, Update};
use miso_core::protocol::{Action, AgentError, Builtin, Outcome, Rejection};
use miso_core::skills::SkillCatalog;
use miso_core::types::{
    InterruptCause, Item, LiveChange, ReasoningItemStatus, Session, UserMessage,
};
use miso_session::LiveSession;
use std::sync::Arc;
use tokio::sync::mpsc;

use super::config_saves::{self, SaveQueue};
mod delegation;
mod results;
use super::{asleep, history};
pub(super) use delegation::Main;
use miso_core::config::Setting;
use miso_core::protocol::ProviderStatus;
use miso_core::providers::SharedProviders;
use std::collections::VecDeque;

pub(crate) async fn run<P: Send + Sync + 'static>(
    mut config: super::LoopConfig<P, Result<Box<dyn AcpClient>, String>>,
) -> Result<(), AgentError> {
    let mut main = Main::new(&mut config)?;
    let super::LoopConfig {
        mut live,
        provider: mut client,
        mut commands,
        wiring,
        ..
    } = config;
    let providers = wiring
        .provider_switch
        .ok_or_else(|| AgentError::Config("Missing provider switch for ACP Main".into()))?;
    let mut close = wiring.close;
    let mut saves = SaveQueue::new(wiring.config);
    let result = drive(
        &mut live,
        &mut client,
        &mut commands,
        &mut close,
        &mut saves,
        &providers,
        &mut main,
    )
    .await;
    while saves.unsettled() {
        let _ = saves.next().await;
    }
    commands.close();
    live.finish_request();
    while let Some(command) = commands.recv().await {
        super::answer_drained_command(command, &live, main.role.root_subagents_mut(), None).await;
    }
    if let Ok(client) = client {
        client.close().await;
    }
    let drained = main.shutdown(&mut live).await;
    let saved = live.close().await;
    if let Some(close) = close.as_mut() {
        close.report_saved(saved.is_ok());
    }
    result.and(drained)
}

async fn drive<P>(
    live: &mut LiveSession,
    client: &mut Result<Box<dyn AcpClient>, String>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    close: &mut Option<RootClose>,
    saves: &mut SaveQueue,
    providers: &SharedProviders<P>,
    main: &mut Main,
) -> Result<(), AgentError> {
    // A crash can lose the coordinator's signal before a safe result was selected.
    if live.wakes_for_external_result()
        && let Some(children) = main.role.root_subagents_mut()
    {
        children.raise_wake();
    }
    let mut rest = asleep::Rest::default();
    // Commands that waited for the history, handled before any other.
    let mut held = VecDeque::new();
    loop {
        let wake = client.is_ok()
            && main
                .role
                .root_subagents()
                .is_some_and(|children| children.signal() == super::ChildSignal::Wake)
            && live.wakes_for_external_result();
        if held.is_empty()
            && close
                .as_mut()
                .is_some_and(|c| c.ready(live, !wake && !live.is_executing(), commands))
        {
            return Ok(());
        }
        rest.note(
            !wake
                && held.is_empty()
                && commands.is_empty()
                && main.is_idle()
                && !live.is_executing()
                && !live.excerpt().is_root_without_turns(),
            asleep::mark(live),
        );
        let command = tokio::select! {
            // A queued stop or close takes priority over an automatic prompt.
            biased;
            command = history::next_command(&mut held, commands) => match command {
                Some(command) => {
                    if asleep::is_access(&command, live.id()) {
                        rest.touch();
                    }
                    Some(command)
                }
                None => return Ok(()),
            },
            event = main.next(live, false) => {
                if let Some(event) = event { main.execute(live, event).await?; }
                continue;
            }
            Some(config) = saves.next() => {
                live.change(|draft| draft.emit(LiveChange::Config(config)));
                continue;
            }
            () = std::future::ready(()), if wake => None,
            () = RootClose::seats_changed(close) => continue,
            () = rest.over() => {
                if rest.unload(live).await {
                    if asleep::sleep_acp(live, main, commands, &mut held, close, saves).await {
                        return Ok(());
                    }
                    rest.touch();
                }
                continue;
            }
        };
        let message = if let Some(command) = command {
            let routed = route_command(
                main.role.root_subagents_mut(),
                &main.env.skills,
                command,
                live,
            )
            .await;
            let action = match routed {
                Some(Routed::Shutdown) => break,
                Some(Routed::Action(action)) => action,
                _ => {
                    live.finish_request();
                    continue;
                }
            };
            if matches!(action, Action::Cancel { .. }) {
                main.stop(live).await?;
                live.finish_request();
                continue;
            }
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
                        let Some(request) =
                            config_saves::request(Setting::Model(model.clone()), live)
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
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            agent.select_model(model.model()),
                        )
                        .await
                        {
                            Ok(Ok(())) => {}
                            Ok(Err(message)) => {
                                live.fail_request(message);
                                continue;
                            }
                            Err(_) => {
                                let reason = "ACP model selection timed out. Reopen this Session.";
                                live.fail_request(reason);
                                live.change(|d| d.emit(LiveChange::RuntimeCapabilities(None)));
                                if let Ok(stale) = std::mem::replace(client, Err(reason.into())) {
                                    stale.close().await;
                                }
                                continue;
                            }
                        }
                        live.change(|draft| {
                            draft.set_model(model);
                            let mut caps = agent.conversation().capabilities.clone();
                            caps.delegation = main.available();
                            draft.emit(LiveChange::RuntimeCapabilities(Some(Arc::new(caps))));
                        });
                        main.refresh(live);
                    }
                    if let Some(request) = request {
                        saves.commit(request);
                    }
                    live.finish_request();
                    continue;
                }
                _ => {}
            }
            let Some(message) = resolve_input(live, action, &main.env.skills, providers) else {
                live.finish_request();
                continue;
            };
            if let Err(reason) = client {
                live.fail_request(reason.clone());
                continue;
            }
            Some(message)
        } else {
            None
        };
        let Ok(agent) = client else {
            continue;
        };
        if let Some(children) = main.role.root_subagents_mut() {
            children.clear_wake();
        }
        let text = results::begin(live, message, &main.env.tool_limits)?;
        if let Err(error) = live.last_saved().await {
            live.report_write_failure(&error);
            live.change(|d| {
                d.apply_certain_decider(Session::revert_child_results);
                d.interrupt_assistant_turn(InterruptCause::ProviderFailure);
            });
            *client = Err("Cannot send an ACP prompt until the Session is saved".into());
            continue;
        }
        let skills = main.env.skills.clone();
        let result = prompt(
            live,
            agent.as_ref(),
            text,
            &skills,
            (commands, &mut held),
            close,
            Some(main),
        )
        .await;
        main.stop(live).await?;
        if !live.session().live().external_permissions().is_empty() {
            live.change(|d| d.emit(LiveChange::ExternalPermissions(Arc::default())));
        }
        match result {
            Ok(End::Finished) => live.change(|d| {
                d.apply_certain_decider(Session::accept_child_results);
                assistant_turns::finalize(d)
            })?,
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
                main.finish(live).await?;
                live.change(|d| {
                    d.apply_certain_decider(Session::interrupt_child_results);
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
fn show_delegation(live: &mut LiveSession, available: bool) {
    if let Some(mut caps) = live.excerpt().live().runtime_capabilities().cloned()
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
    (commands, held): (
        &mut mpsc::UnboundedReceiver<Command>,
        &mut VecDeque<Command>,
    ),
    close: &mut Option<RootClose>,
    mut main: Option<&mut Main>,
) -> Result<End, String> {
    if let Some(main) = main.as_deref_mut() {
        main.reject_waiting_calls();
    }
    let (tx, mut rx) = mpsc::channel(32);
    let response = agent.prompt(text, tx);
    tokio::pin!(response);
    let result = loop {
        let parked = !live.session().live().external_permissions().is_empty();
        let shutdown = if parked
            && close
                .as_mut()
                .is_some_and(|c| c.ready(live, !live.is_executing(), commands))
        {
            true
        } else {
            tokio::select! {
                // Poll the send before an already queued Cancel. Otherwise the stop
                // could reach the CLI before the prompt it names.
                biased;
                result = &mut response => break result,
                cmd = history::next_command(held, commands) => {
                    let routed = match cmd {
                        Some(cmd) => route_command(main.as_deref_mut().and_then(|m| m.role.root_subagents_mut()), skills, cmd, live).await,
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
                event = async {
                    match main.as_deref_mut() {
                        Some(main) => main.next(live, true).await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let (Some(main), Some(event)) = (main.as_deref_mut(),event) {
                        main.execute(live, event).await.map_err(|e| e.to_string())?;
                    }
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
        if let Some(main) = main.as_deref_mut() {
            main.finish(live).await.map_err(|e| e.to_string())?;
        }
        live.change(|draft| {
            draft.emit(LiveChange::ExternalPermissions(Arc::default()));
            draft.apply_certain_decider(Session::interrupt_child_results);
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
    if let Some(main) = main {
        main.finish(live).await.map_err(|e| e.to_string())?;
    }
    // A final response can be ready at the same time as the last chunks.
    while let Ok(update) = rx.try_recv() {
        publish(live, update)?;
    }
    match result? {
        PromptEnd::Finished => Ok(End::Finished),
        PromptEnd::Cancelled => {
            live.change(|d| {
                d.apply_certain_decider(Session::interrupt_child_results);
                d.interrupt_assistant_turn(InterruptCause::UserStop);
                if d.session().delegation().is_none() {
                    d.apply_certain_decider(Session::record_stop);
                }
            });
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
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant())
        .filter(|turn| turn.ended_at().is_none())
        .and_then(|turn| turn.items().back())
        .map(AsRef::as_ref);
    if !matches!(update, Update::Thought(_) | Update::Withdraw(_))
        && matches!(last,Some(Item::Reasoning(r)) if r.status()==ReasoningItemStatus::Running)
    {
        assistant_turns::complete_reasoning(live, None, vec![], vec![], None)
            .map_err(|error| error.to_string())?;
    }
    let delta = match update {
        Update::Withdraw(id) => {
            let mut pending = live.session().live().external_permissions().clone();
            Arc::make_mut(&mut pending).retain(|request| request.id != id);
            live.change(|draft| draft.emit(LiveChange::ExternalPermissions(pending)));
            return Ok(());
        }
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

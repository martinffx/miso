use crate::agent::projection::prompt_turns_for_pending_call;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::SessionRuntime;
use crate::agent::types::{CallSettings, Session};
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderEvent;
use futures::StreamExt;
use std::pin::Pin;
use tokio::sync::mpsc;

/// The agent loop: a long-lived async task that owns one session.
///
/// Spawned once when the session starts. It owns the session as a stack local
/// and runs until the command channel closes.
///
/// Uses `tokio::select!` to process commands and stream events concurrently,
/// so cancellation can be handled mid-stream.
pub async fn agent_task<P: Provider>(
    mut command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    mut session_runtime: SessionRuntime,
) -> Result<(), AgentError> {
    let mut session = initial_session;
    let mut allow_startup_call = !session.pending_user_turn_ids.is_empty();
    let runtime_settings = initial_settings;
    let mut active_stream: Option<Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>> =
        None;

    if !session.turns().is_empty() && !send_snapshot(&event_tx, &session).await {
        return Ok(());
    }

    loop {
        if allow_startup_call
            && active_stream.is_none()
            && !session.pending_user_turn_ids.is_empty()
            && !session.is_in_flight()
        {
            let pending_turn_ids = session.take_pending_user_turns_for_call();
            session.start_assistant_turn();
            if !send_snapshot(&event_tx, &session).await {
                break;
            }

            let prompt = prompt_turns_for_pending_call(&session, &pending_turn_ids);
            let stream = provider
                .stream(session.id, &prompt, &runtime_settings)
                .await;
            active_stream = Some(Box::pin(stream));
            continue;
        }

        if active_stream.is_none() {
            let cmd = match command_rx.recv().await {
                Some(cmd) => cmd,
                None => break,
            };
            if matches!(cmd, Command::Enqueue(_)) {
                allow_startup_call = true;
            }
            if !process_command(
                &mut session,
                &mut session_runtime,
                cmd,
                &event_tx,
                &mut allow_startup_call,
            )
            .await
            {
                break;
            }
            continue;
        }

        let stream = active_stream.as_mut().expect("active stream must exist");
        tokio::select! {
            biased;
            cmd = command_rx.recv() => {
                match cmd {
                    Some(Command::Enqueue(msg)) => {
                        session.enqueue(msg);
                        persist_boundary(&mut session_runtime, &session, &event_tx).await;
                        if !send_snapshot(&event_tx, &session).await {
                            break;
                        }
                    }
                    Some(Command::Cancel) => {
                        active_stream = None;
                        session.interrupt_assistant_turn();
                        persist_boundary(&mut session_runtime, &session, &event_tx).await;
                        if !send_snapshot(&event_tx, &session).await {
                            break;
                        }
                    }
                    Some(Command::Shutdown) => {
                        session.interrupt_assistant_turn();
                        if let Err(err) = persist_required(&mut session_runtime, &session, &event_tx).await {
                            return Err(err);
                        }
                        if !send_snapshot(&event_tx, &session).await {
                            break;
                        }
                        return Ok(());
                    }
                    Some(Command::SwitchSession(session_id)) => {
                        active_stream = None;
                        session.interrupt_assistant_turn();
                        if let Err(err) = persist_required(&mut session_runtime, &session, &event_tx).await {
                            return Err(err);
                        }
                        match session_runtime.switch_to(session_id) {
                            Ok(next_session) => {
                                session = next_session;
                                allow_startup_call = !session.pending_user_turn_ids().is_empty();
                                if !send_snapshot(&event_tx, &session).await {
                                    break;
                                }
                            }
                            Err(err) => {
                                if !send_snapshot(&event_tx, &session).await {
                                    break;
                                }
                                if !send_error(&event_tx, AgentError::Other(err.to_string())).await {
                                    break;
                                }
                            }
                        }
                    }
                    None => {
                        session.interrupt_assistant_turn();
                        if let Err(err) = persist_required(&mut session_runtime, &session, &event_tx).await {
                            return Err(err);
                        }
                        let _ = send_snapshot(&event_tx, &session).await;
                        return Ok(());
                    }
                }
            }
            maybe_event = stream.next() => {
                match handle_stream_event(&mut session, &mut session_runtime, maybe_event, &event_tx).await {
                    StreamAction::Continue => {}
                    StreamAction::DropStream => {
                        active_stream = None;
                    }
                    StreamAction::Shutdown => {
                        break;
                    }
                }
            }
        }
    }

    Ok(())
}

/// Process a command when no stream is active.
/// Returns false if the event channel is closed (time to shut down).
async fn process_command(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    cmd: Command,
    event_tx: &mpsc::Sender<AgentEvent>,
    allow_startup_call: &mut bool,
) -> bool {
    match cmd {
        Command::Enqueue(msg) => {
            session.enqueue(msg);
            persist_boundary(session_runtime, session, event_tx).await;
            send_snapshot(event_tx, session).await
        }
        Command::Cancel => true,
        Command::Shutdown => false,
        Command::SwitchSession(session_id) => match session_runtime.switch_to(session_id) {
            Ok(next_session) => {
                *session = next_session;
                *allow_startup_call = !session.pending_user_turn_ids().is_empty();
                send_snapshot(event_tx, session).await
            }
            Err(err) => send_error(event_tx, AgentError::Other(err.to_string())).await,
        },
    }
}

/// What to do after handling a stream event.
enum StreamAction {
    Continue,
    DropStream,
    Shutdown,
}

/// Handle a single event from the provider stream.
async fn handle_stream_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    maybe_event: Option<ProviderEvent>,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> StreamAction {
    match maybe_event {
        Some(ProviderEvent::TextDelta(delta)) => {
            session.append_response_text(&delta);
            if !send_snapshot(event_tx, session).await {
                return StreamAction::Shutdown;
            }
            StreamAction::Continue
        }
        Some(ProviderEvent::Done { stop_reason }) => {
            session.finalize_assistant_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            let _ = stop_reason;
            if !send_snapshot(event_tx, session).await {
                return StreamAction::Shutdown;
            }
            StreamAction::DropStream
        }
        Some(ProviderEvent::Error(err)) => {
            session.interrupt_assistant_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return StreamAction::Shutdown;
            }
            if !send_error(event_tx, AgentError::Provider(err)).await {
                return StreamAction::Shutdown;
            }
            StreamAction::DropStream
        }
        None => {
            session.interrupt_assistant_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return StreamAction::Shutdown;
            }
            StreamAction::DropStream
        }
    }
}

/// Send a session snapshot to the UI.
/// Returns false if the event channel is closed (time to shut down).
async fn send_snapshot(event_tx: &mpsc::Sender<AgentEvent>, session: &Session) -> bool {
    event_tx
        .send(AgentEvent::SessionSnapshot(session.clone()))
        .await
        .is_ok()
}

async fn send_error(event_tx: &mpsc::Sender<AgentEvent>, err: AgentError) -> bool {
    event_tx.send(AgentEvent::Error(err)).await.is_ok()
}

async fn persist_boundary(
    session_runtime: &mut SessionRuntime,
    session: &Session,
    event_tx: &mpsc::Sender<AgentEvent>,
) {
    if let Err(err) = session_runtime.persist(session) {
        let _ = send_error(
            event_tx,
            AgentError::Other(format!("session persistence failed: {err}")),
        )
        .await;
    }
}

async fn persist_required(
    session_runtime: &mut SessionRuntime,
    session: &Session,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> Result<(), AgentError> {
    if let Err(err) = session_runtime.persist(session) {
        let err = AgentError::Other(format!("session persistence failed: {err}"));
        let _ = send_error(event_tx, err.clone()).await;
        return Err(err);
    }
    Ok(())
}

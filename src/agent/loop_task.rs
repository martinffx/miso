use crate::agent::projection::prompt_turns_for_pending_call;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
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
    initial_session: Option<Session>,
) {
    let mut session = initial_session.unwrap_or_default();
    let mut allow_startup_call = !session.pending_user_turn_ids.is_empty();
    let runtime_settings = initial_settings;
    let mut active_stream: Option<Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>> =
        None;

    if !session.turns().is_empty() && !send_snapshot(&event_tx, &session).await {
        return;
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
            if !process_command(&mut session, cmd, &event_tx).await {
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
                        if !send_snapshot(&event_tx, &session).await {
                            break;
                        }
                    }
                    Some(Command::Cancel) => {
                        active_stream = None;
                        session.interrupt_assistant_turn();
                        if !send_snapshot(&event_tx, &session).await {
                            break;
                        }
                    }
                    None => {
                        break;
                    }
                }
            }
            maybe_event = stream.next() => {
                match handle_stream_event(&mut session, maybe_event, &event_tx).await {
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
}

/// Process a command when no stream is active.
/// Returns false if the event channel is closed (time to shut down).
async fn process_command(
    session: &mut Session,
    cmd: Command,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> bool {
    match cmd {
        Command::Enqueue(msg) => {
            session.enqueue(msg);
            send_snapshot(event_tx, session).await
        }
        Command::Cancel => true,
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
            let _ = stop_reason;
            if !send_snapshot(event_tx, session).await {
                return StreamAction::Shutdown;
            }
            StreamAction::DropStream
        }
        Some(ProviderEvent::Error(err)) => {
            session.interrupt_assistant_turn();
            if !send_snapshot(event_tx, session).await {
                return StreamAction::Shutdown;
            }
            if event_tx
                .send(AgentEvent::Error(AgentError::Provider(err)))
                .await
                .is_err()
            {
                return StreamAction::Shutdown;
            }
            StreamAction::DropStream
        }
        None => {
            session.interrupt_assistant_turn();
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

use crate::agent::projection::prompt_turns_for_pending_call;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::types::{CallSettings, Session, TurnId};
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
) {
    let mut session = Session::with_settings(initial_settings);
    let mut active_stream: Option<Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>> =
        None;

    loop {
        if active_stream.is_none()
            && !session.pending_user_turn_ids.is_empty()
            && !session.is_in_flight()
        {
            let pending_turn_ids = session.take_pending_user_turns_for_call();
            session.start_assistant_turn();
            if !send_snapshot(&event_tx, &session).await {
                break;
            }

            match wait_for_stream_start(
                &provider,
                &mut session,
                &pending_turn_ids,
                &mut command_rx,
                &event_tx,
            )
            .await
            {
                StartupAction::Started(stream) => active_stream = Some(stream),
                StartupAction::Aborted => {}
                StartupAction::Shutdown => break,
            }
            continue;
        }

        if active_stream.is_none() {
            let cmd = match command_rx.recv().await {
                Some(cmd) => cmd,
                None => break,
            };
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
                    Some(Command::NewSession) => {
                        active_stream = None;
                        session = new_session_with_current_settings(&session);
                        if !send_snapshot(&event_tx, &session).await {
                            break;
                        }
                    }
                    Some(Command::SetModel(model)) => {
                        session.settings.model = model;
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

enum StartupAction {
    Started(Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>),
    Aborted,
    Shutdown,
}

async fn wait_for_stream_start<P: Provider>(
    provider: &P,
    session: &mut Session,
    pending_turn_ids: &[TurnId],
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> StartupAction {
    let startup_prompt = prompt_turns_for_pending_call(session, pending_turn_ids);
    let startup_settings = session.settings().clone();
    let startup = provider.stream(session.id(), &startup_prompt, &startup_settings);
    tokio::pin!(startup);

    loop {
        tokio::select! {
            biased;
            cmd = command_rx.recv() => {
                match cmd {
                    Some(Command::Enqueue(msg)) => {
                        session.enqueue(msg);
                        if !send_snapshot(event_tx, session).await {
                            return StartupAction::Shutdown;
                        }
                    }
                    Some(Command::Cancel) => {
                        session.interrupt_assistant_turn();
                        if !send_snapshot(event_tx, session).await {
                            return StartupAction::Shutdown;
                        }
                        return StartupAction::Aborted;
                    }
                    Some(Command::NewSession) => {
                        *session = new_session_with_current_settings(session);
                        if !send_snapshot(event_tx, session).await {
                            return StartupAction::Shutdown;
                        }
                        return StartupAction::Aborted;
                    }
                    Some(Command::SetModel(model)) => {
                        session.settings.model = model;
                        if !send_snapshot(event_tx, session).await {
                            return StartupAction::Shutdown;
                        }
                    }
                    None => return StartupAction::Shutdown,
                }
            }
            stream = &mut startup => {
                return StartupAction::Started(stream);
            }
        }
    }
}

fn new_session_with_current_settings(session: &Session) -> Session {
    Session::with_settings(session.settings.clone())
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
        Command::Cancel => {
            // No-op when idle
            true
        }
        Command::NewSession => {
            *session = new_session_with_current_settings(session);
            send_snapshot(event_tx, session).await
        }
        Command::SetModel(model) => {
            session.settings.model = model;
            send_snapshot(event_tx, session).await
        }
    }
}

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

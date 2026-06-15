use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::types::{CallSettings, Entry, EntryStatus, Session};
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
        // If we should start a cycle, do so now
        if active_stream.is_none() && session.has_queued_messages() && !session.is_in_flight() {
            // Drain queue into log as finalized user entries
            session.drain_queue_into_log();

            // Create a new streaming assistant entry
            let assistant_entry = Entry::new_assistant_streaming();
            session.push_entry(assistant_entry);
            if !send_snapshot(&event_tx, &session).await {
                break;
            }

            match wait_for_stream_start(&provider, &mut session, &mut command_rx, &event_tx).await {
                StartupAction::Started(stream) => active_stream = Some(stream),
                StartupAction::Aborted => {}
                StartupAction::Shutdown => break,
            }
            continue;
        }

        // If no stream is active, just wait for commands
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

        // Stream is active: race between commands and stream events
        let stream = active_stream.as_mut().unwrap();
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
                        // Drop the stream, mark in-flight as Interrupted
                        active_stream = None;
                        if let Some(entry) = session.in_flight_entry_mut() {
                            entry.mark_status(EntryStatus::Interrupted);
                            if !send_snapshot(&event_tx, &session).await {
                                break;
                            }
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
                        session.set_model(model);
                        if !send_snapshot(&event_tx, &session).await {
                            break;
                        }
                    }
                    None => {
                        // Command channel closed, UI is gone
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

fn new_session_with_current_settings(session: &Session) -> Session {
    Session::with_settings(session.settings().clone())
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
            session.set_model(model);
            send_snapshot(event_tx, session).await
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
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> StartupAction {
    let startup_log = session.log().to_vec();
    let startup_settings = session.settings().clone();
    let startup = provider.stream(session.id(), &startup_log, &startup_settings);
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
                        if let Some(entry) = session.in_flight_entry_mut() {
                            entry.mark_status(EntryStatus::Interrupted);
                            if !send_snapshot(event_tx, session).await {
                                return StartupAction::Shutdown;
                            }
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
                        session.set_model(model);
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

/// What to do after handling a stream event.
enum StreamAction {
    /// Keep the stream active and continue the loop.
    Continue,
    /// The stream is done or errored; drop it.
    DropStream,
    /// The event channel is closed; shut down the agent task.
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
            if let Some(entry) = session.in_flight_entry_mut() {
                entry.append_text(&delta);
                if !send_snapshot(event_tx, session).await {
                    return StreamAction::Shutdown;
                }
            }
            StreamAction::Continue
        }
        Some(ProviderEvent::Done { stop_reason }) => {
            if let Some(entry) = session.in_flight_entry_mut() {
                entry.mark_status(EntryStatus::Finalized);
                // TODO(#42): store stop_reason in entry for v2
                let _ = stop_reason;
                if !send_snapshot(event_tx, session).await {
                    return StreamAction::Shutdown;
                }
            }
            StreamAction::DropStream
        }
        Some(ProviderEvent::Error(err)) => {
            if let Some(entry) = session.in_flight_entry_mut() {
                entry.mark_status(EntryStatus::Interrupted);
                if !send_snapshot(event_tx, session).await {
                    return StreamAction::Shutdown;
                }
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
            // Stream ended without Done — connection drop or abnormal termination
            if let Some(entry) = session.in_flight_entry_mut() {
                entry.mark_status(EntryStatus::Interrupted);
                if !send_snapshot(event_tx, session).await {
                    return StreamAction::Shutdown;
                }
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

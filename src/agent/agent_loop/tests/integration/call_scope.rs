//! What a Provider Call and the end of a Session tell the provider: the call's scope, and
//! `end_session` on every way a Session ends.
use super::common::*;
use crate::agent::agent_loop::harness::LoopHarness;
use crate::agent::agent_loop::provider_switch_tests::{model, switch_to};
use crate::agent::agent_loop::{LoopWiring, child_task};
use crate::agent::agent_loop::{ProviderSwitch, RootClose};
use crate::agent::definitions::ChildSettings;
use crate::agent::live_session::{LiveSession, StartupSessionMode};
use crate::agent::projection::PromptProjection;
use crate::agent::protocol::{Action, AgentError, Command};
use crate::agent::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, Session,
    TurnStatus,
};
use crate::auth::CredentialStatus;
use crate::config::{ProviderId, ToolLimits};
use crate::instructions::InstructionSet;
use crate::project::ClientEnv;
use crate::prompt::PromptModeRegistry;
use crate::provider::trait_def::Provider;
use crate::provider::types::{CallPurpose, CallScope, ProviderEvent, StopReason};
use crate::session_store::SessionStore;
use crate::tool::ToolRegistry;
use futures::{StreamExt, stream};
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, PartialEq)]
enum Note {
    Call(&'static str, CallScope),
    Ended(&'static str, Uuid),
    StreamDropped,
}

type Notes = Arc<Mutex<Vec<Note>>>;

/// Answers "ok" to every call and notes each scope it is given and each Session it is told ended.
struct Recorder {
    name: &'static str,
    notes: Notes,
}

impl Provider for Recorder {
    async fn stream(
        &self,
        scope: &CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.notes
            .lock()
            .unwrap()
            .push(Note::Call(self.name, scope.clone()));
        Box::pin(stream::iter(vec![
            ProviderEvent::TextDelta("ok".into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]))
    }

    fn end_session(&self, session_id: Uuid) {
        self.notes
            .lock()
            .unwrap()
            .push(Note::Ended(self.name, session_id));
    }
}

/// Streams `events` and then stays open. Notes when the stream is dropped, so a test sees whether
/// that came before the provider was told the Session ended.
struct Parked {
    events: Vec<ProviderEvent>,
    notes: Notes,
}

struct NoteDrop(Notes);

impl Drop for NoteDrop {
    fn drop(&mut self) {
        self.0.lock().unwrap().push(Note::StreamDropped);
    }
}

impl Provider for Parked {
    async fn stream(
        &self,
        scope: &CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.notes
            .lock()
            .unwrap()
            .push(Note::Call("root", scope.clone()));
        let guard = NoteDrop(self.notes.clone());
        Box::pin(
            stream::iter(self.events.clone())
                .chain(stream::pending())
                .inspect(move |_| {
                    let _ = &guard;
                }),
        )
    }

    fn end_session(&self, session_id: Uuid) {
        self.notes
            .lock()
            .unwrap()
            .push(Note::Ended("root", session_id));
    }
}

fn open_text() -> Vec<ProviderEvent> {
    vec![ProviderEvent::TextDelta("hi".into())]
}

fn text_then_done() -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::TextDelta("hi".into()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

fn streaming(session: &Session) -> bool {
    session
        .turns()
        .get(1)
        .map(|turn| &**turn)
        .and_then(assistant_turn_text)
        .as_deref()
        == Some("hi")
}

/// The stream's drop comes first, then the provider is told the Session ended.
fn assert_dropped_before_ended(notes: &[Note], ended: Uuid) {
    assert!(
        matches!(notes, [Note::Call(..), Note::StreamDropped, Note::Ended("root", id)] if *id == ended),
        "{notes:?}"
    );
}

fn notes_of(notes: &Notes) -> Vec<Note> {
    std::mem::take(&mut *notes.lock().unwrap())
}

fn env() -> ClientEnv {
    ClientEnv::from_vars([("MISO_SCOPE_TEST", "set")])
}

fn answered(session: &Session) -> bool {
    session
        .turns()
        .get(1)
        .map(|turn| &**turn)
        .and_then(assistant_turn_status)
        == Some(TurnStatus::Finalized)
}

fn submit(commands: &RootCommands, text: &str) {
    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        })
        .unwrap();
}

/// A root loop over `Recorder`, running in a store whose Workspace Root is `/tmp/projects/miso`.
fn root(
    notes: &Notes,
) -> (
    tempfile::TempDir,
    Uuid,
    SessionStore,
    RootCommands,
    tokio::task::JoinHandle<Result<Session, AgentError>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _) = start_runtime(store.clone(), StartupSessionMode::New);
    let id = runtime.session().id();
    let (commands, rx) = root_channel(id);
    let provider = Recorder {
        name: "root",
        notes: notes.clone(),
    };
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            env: env(),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(rx, provider, runtime, Arc::new(ToolRegistry::default()))
    }));
    (dir, id, store, commands, run)
}

#[tokio::test]
async fn a_chat_call_carries_the_sessions_root_environment_and_purpose() {
    let notes = Notes::default();
    let (_dir, _id, store, commands, run) = root(&notes);
    submit(&commands, "hello");
    let session = wait_for_snapshot(500, answered).await;

    drop(commands);
    run.await.unwrap().unwrap();

    let expected = CallScope {
        session_id: session.id(),
        workspace_root: store.origin().workspace_root().to_path_buf(),
        env: env(),
        purpose: CallPurpose::Conversation,
    };
    assert_eq!(
        notes_of(&notes),
        vec![
            Note::Call("root", expected),
            Note::Ended("root", session.id())
        ]
    );
}

#[tokio::test]
async fn the_session_ends_for_the_provider_when_the_loop_exits() {
    let notes = Notes::default();
    let (_dir, id, _store, commands, run) = root(&notes);

    drop(commands);
    run.await.unwrap().unwrap();

    assert_eq!(notes_of(&notes), vec![Note::Ended("root", id)]);
}

#[tokio::test]
async fn clear_ends_the_old_session_for_the_provider() {
    let notes = Notes::default();
    let (_dir, _id, _store, commands, run) = root(&notes);
    submit(&commands, "hello");
    let old = wait_for_snapshot(500, answered).await;

    submit(&commands, "/clear");
    let fresh = wait_for_snapshot(500, |session| {
        session.id() != old.id() && session.turns().is_empty()
    })
    .await;

    let after_clear = notes_of(&notes);
    assert!(
        matches!(&after_clear[..], [Note::Call(..), Note::Ended("root", ended)] if *ended == old.id())
    );

    drop(commands);
    run.await.unwrap().unwrap();
    assert_eq!(notes_of(&notes), vec![Note::Ended("root", fresh.id())]);
}

#[tokio::test]
async fn a_finished_subagent_ends_its_session_for_the_provider() {
    let notes = Notes::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut session = Session::default();
    session = Session::delegated_from(
        std::mem::take(&mut session),
        DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look around".into(),
            },
            "inspection".into(),
        ),
    );
    let child_id = session.id();
    let runtime = LiveSession::start_child(store, session).unwrap();
    let (_commands, rx) = root_channel(child_id);
    let settings = ChildSettings {
        call_settings: CallSettings::default(),
        mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
        instructions: InstructionSet::default(),
        tools: ToolRegistry::default(),
    };

    child_task(
        rx,
        Recorder {
            name: "child",
            notes: notes.clone(),
        },
        runtime,
        settings,
        ToolLimits::default(),
        crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        None,
    )
    .await
    .unwrap();

    let notes = notes_of(&notes);
    assert!(
        matches!(&notes[..], [Note::Call("child", scope), Note::Ended("child", ended)]
        if scope.session_id == child_id && *ended == child_id)
    );
}

#[tokio::test]
async fn a_provider_switch_ends_the_session_for_the_provider_it_leaves() {
    let notes = Notes::default();
    let switch = ProviderSwitch::new(
        {
            let notes = notes.clone();
            move |_| {
                let provider = Recorder {
                    name: "switched",
                    notes: notes.clone(),
                };
                Box::pin(async move { Ok(provider) })
            }
        },
        || {
            vec![(
                ProviderId::new("openrouter").unwrap(),
                CredentialStatus::Available,
            )]
        },
    );
    let initial = Recorder {
        name: "initial",
        notes: notes.clone(),
    };
    let child = Arc::new(Recorder {
        name: "child",
        notes: notes.clone(),
    });
    let mut harness = LoopHarness::root_with_switch(switch, initial, child, Vec::new());

    switch_to(&mut harness, model("openrouter/moonshotai/kimi-k3")).await;

    assert_eq!(notes_of(&notes), vec![Note::Ended("initial", harness.id)]);
}

#[tokio::test]
async fn shutdown_drops_an_open_stream_before_the_session_ends() {
    let notes = Notes::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _) = start_runtime(store, StartupSessionMode::New);
    let id = runtime.session().id();
    let (commands, rx) = root_channel(id);
    let provider = Parked {
        events: open_text(),
        notes: notes.clone(),
    };
    let run = tokio::spawn(run_agent_loop(LoopConfig::new(
        rx,
        provider,
        runtime,
        Arc::new(ToolRegistry::default()),
    )));
    submit(&commands, "hello");
    wait_for_snapshot(500, streaming).await;

    commands.send_command(Command::Shutdown).unwrap();
    run.await.unwrap().unwrap();

    assert_dropped_before_ended(&notes_of(&notes), id);
}

#[tokio::test]
async fn a_root_closing_while_tools_wait_for_approval_drops_the_stream_before_the_session_ends() {
    let notes = Notes::default();
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _) = start_runtime(store.clone(), StartupSessionMode::New);
    let id = runtime.session().id();
    let (commands, rx) = root_channel(id);
    let StreamScript::Finite(mut events) = shell_calls(&[("only", "printf ran > ran.txt")]) else {
        unreachable!("shell_calls is finite");
    };
    events.truncate(2);
    events.push(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    let provider = Parked {
        events,
        notes: notes.clone(),
    };
    let (seats, seats_rx) = tokio::sync::watch::channel(1);
    let config = sh_workspace_config(
        rx,
        provider,
        runtime,
        workspace.path().to_path_buf(),
        ToolLimits::default(),
        Arc::default(),
    );
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            close: Some(RootClose::new(seats_rx, Box::new(|| true))),
            ..config.wiring
        },
        ..config
    }));
    submit(&commands, "run it");
    wait_for_awaiting_approvals().await;

    seats.send_replace(0);
    run.await.unwrap().unwrap();

    assert_dropped_before_ended(&notes_of(&notes), id);
}

#[tokio::test]
async fn clear_drops_an_open_stream_before_the_old_session_ends() {
    let notes = Notes::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _) = start_runtime(store, StartupSessionMode::New);
    let old = runtime.session().id();
    let (commands, rx) = root_channel(old);
    let provider = Parked {
        events: open_text(),
        notes: notes.clone(),
    };
    let run = tokio::spawn(run_agent_loop(LoopConfig::new(
        rx,
        provider,
        runtime,
        Arc::new(ToolRegistry::default()),
    )));
    submit(&commands, "hello");
    wait_for_snapshot(500, streaming).await;

    submit(&commands, "/clear");
    wait_for_snapshot(500, |session| {
        session.id() != old && session.turns().is_empty()
    })
    .await;

    assert_dropped_before_ended(&notes_of(&notes), old);
    drop(commands);
    run.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_provider_switch_leaves_no_stream_open_when_the_session_ends_for_the_old_provider() {
    let notes = Notes::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _) = start_runtime(store, StartupSessionMode::New);
    let id = runtime.session().id();
    let (commands, rx) = root_channel(id);
    let switch = ProviderSwitch::new(
        {
            let notes = notes.clone();
            move |_| {
                let provider = Parked {
                    events: text_then_done(),
                    notes: notes.clone(),
                };
                Box::pin(async move { Ok(provider) })
            }
        },
        || {
            vec![(
                ProviderId::new("openrouter").unwrap(),
                CredentialStatus::Available,
            )]
        },
    );
    let provider = Parked {
        events: text_then_done(),
        notes: notes.clone(),
    };
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            provider_switch: Some(switch),
            ..LoopWiring::default()
        },
        settings: CallSettings::on_openai(),
        ..LoopConfig::new(rx, provider, runtime, Arc::new(ToolRegistry::default()))
    }));
    submit(&commands, "hello");
    wait_for_snapshot(500, answered).await;

    let reply = commands.request(Action::SetModel(model("openrouter/moonshotai/kimi-k3")));
    let reply = tokio::time::timeout(std::time::Duration::from_secs(5), reply)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        reply,
        crate::agent::protocol::Reply::Accepted { .. }
    ));

    assert_dropped_before_ended(&notes_of(&notes), id);
    drop(commands);
    run.await.unwrap().unwrap();
}

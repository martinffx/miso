//! What a Provider Call and the end of a Session tell the provider: the call's scope, and
//! `end_session` on every way a Session ends.
use super::common::*;
use crate::agent::agent_loop::ProviderSwitch;
use crate::agent::agent_loop::harness::LoopHarness;
use crate::agent::agent_loop::provider_switch_tests::{model, switch_to};
use crate::agent::agent_loop::{LoopWiring, child_task};
use crate::agent::definitions::ChildSettings;
use crate::agent::live_session::{LiveSession, StartupSessionMode};
use crate::agent::projection::PromptProjection;
use crate::agent::protocol::{Action, AgentError};
use crate::agent::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, Session,
    TurnStatus,
};
use crate::auth::CredentialStatus;
use crate::config::{ProviderKind, ToolLimits};
use crate::instructions::InstructionSet;
use crate::project::ClientEnv;
use crate::prompt::PromptModeRegistry;
use crate::provider::trait_def::Provider;
use crate::provider::types::{CallPurpose, CallScope, ProviderEvent, StopReason};
use crate::session_store::SessionStore;
use crate::tool::ToolRegistry;
use futures::stream;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, PartialEq)]
enum Note {
    Call(&'static str, CallScope),
    Ended(&'static str, Uuid),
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
        || vec![(ProviderKind::OpenRouter, CredentialStatus::Available)],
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

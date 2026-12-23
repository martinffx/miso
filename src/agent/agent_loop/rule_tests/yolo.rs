use super::shared_rules::{child_with_real_shell, real_shell};
use super::*;
use crate::agent::protocol::{Outcome, Reply};
use crate::agent::shell_permissions::DefaultRules;
use crate::agent::types::ToolItemStatus;
use crate::agent::types::event::Rejection;
use crate::identity::Same;

// --- Yolo Mode: SetYolo through the loop, with the production shell tool ------------------------

/// A root loop running the production shell tool in a scratch workspace with no rules.
struct YoloLoop {
    harness: LoopHarness,
    workspace: tempfile::TempDir,
    streams: mpsc::UnboundedReceiver<StreamHandle>,
}

fn yolo_loop() -> YoloLoop {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, streams) = inert();
    let harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![real_shell(workspace.path(), &permissions)],
        LoopRules::Root {
            reader: permissions,
            writer,
        },
    );
    YoloLoop {
        harness,
        workspace,
        streams,
    }
}

impl YoloLoop {
    /// Submits a message and returns the stream of the provider call it starts.
    async fn next_stream(&mut self) -> StreamHandle {
        self.harness.send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: ("go").into(),
        });
        tokio::time::timeout(std::time::Duration::from_secs(3), self.streams.recv())
            .await
            .expect("a provider call starts")
            .expect("stream handle")
    }

    /// Has the model issue `commands` as one complete response.
    async fn issue(&mut self, commands: &[&str]) -> StreamHandle {
        let stream = self.next_stream().await;
        let calls: Vec<_> = commands.iter().map(|command| ("shell", *command)).collect();
        call_events(&stream, &calls);
        done(&stream);
        stream
    }

    async fn set_yolo(&mut self, on: bool) {
        let reply = self.harness.request(Action::SetYolo(on));
        accepted(reply).await;
        assert_eq!(self.harness.session().yolo(), on);
    }
}

async fn accepted(receiver: tokio::sync::oneshot::Receiver<Reply>) -> Reply {
    let reply = tokio::time::timeout(std::time::Duration::from_secs(3), receiver)
        .await
        .expect("a reply arrives")
        .expect("the reply is sent");
    assert!(matches!(reply, Reply::Accepted { .. }), "{reply:?}");
    reply
}

/// The shell call for `command` by its raw input: a call refused before its gate has no
/// canonical arguments.
fn shell_call_by_input(session: &Session, command: &str) -> Option<crate::agent::types::ToolItem> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items().iter())
        .find_map(|item| match &**item {
            crate::agent::types::Item::Tool(tool)
                if tool.name() == "shell" && tool.input().contains(command) =>
            {
                Some(tool.clone())
            }
            _ => None,
        })
}

fn failed_with_yolo_refused(session: &Session, command: &str) -> bool {
    shell_call_by_input(session, command).is_some_and(|tool| {
        tool.status() == ToolItemStatus::Failed
            && tool.result().and_then(|result| result.code()) == Some("yolo_refused")
    })
}

/// An unreadable command: the lexer cannot read command substitution.
const UNREADABLE: &str = "echo $(date)";

#[tokio::test]
async fn yolo_refuses_a_new_unreadable_call_without_an_approval() {
    let mut yolo = yolo_loop();
    yolo.set_yolo(true).await;
    let _stream = yolo.issue(&[UNREADABLE]).await;

    let mut prompted = false;
    let session = yolo
        .harness
        .session_until(|session| {
            prompted |= offered(session).is_some();
            failed_with_yolo_refused(session, UNREADABLE)
        })
        .await;
    let tool = shell_call_by_input(&session, UNREADABLE).unwrap();
    assert!(tool.approval().is_none(), "no approval item was created");
    assert!(!prompted);
}

#[tokio::test]
async fn yolo_waits_for_approval_on_a_program_path_outside_the_workspace() {
    const OUTSIDE: &str = "../other/deploy.sh";
    let mut yolo = yolo_loop();
    yolo.set_yolo(true).await;
    let _stream = yolo.issue(&[OUTSIDE]).await;

    let session = yolo
        .harness
        .session_until(|session| offered(session).is_some())
        .await;
    assert_eq!(
        shell_status(&session, OUTSIDE),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert!(!failed_with_yolo_refused(&session, OUTSIDE));
}

#[tokio::test]
async fn setting_yolo_starts_a_waiting_readable_call() {
    let mut yolo = yolo_loop();
    // `touch` is not a default rule, so the call waits for a decision.
    let _stream = yolo.issue(&["touch started_by_yolo"]).await;
    yolo.harness
        .session_until(|session| offered(session).is_some())
        .await;
    assert!(!yolo.workspace.path().join("started_by_yolo").exists());

    yolo.set_yolo(true).await;
    yolo.harness
        .session_until(|session| {
            shell_status(session, "touch started_by_yolo") == Some(ToolItemStatus::Completed)
        })
        .await;
    assert!(yolo.workspace.path().join("started_by_yolo").exists());
}

#[tokio::test]
async fn turning_yolo_on_leaves_a_waiting_unreadable_call_awaiting_approval() {
    let mut yolo = yolo_loop();
    let _stream = yolo.issue(&[UNREADABLE]).await;
    yolo.harness
        .session_until(|session| offered(session).is_some())
        .await;

    yolo.set_yolo(true).await;
    let session = yolo.harness.session();
    assert_eq!(
        shell_status(&session, UNREADABLE),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert!(!failed_with_yolo_refused(&session, UNREADABLE));
}

#[tokio::test]
async fn a_loop_started_from_a_yolo_session_refuses_before_any_command() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().into(),
        crate::project::Project::from_cwd(dir.path()).unwrap(),
    );
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut stored = runtime.session().clone();
    crate::agent::types::apply_decider(&mut stored, |s| s.set_yolo(true)).unwrap();
    seed(&store, &stored);
    let id = stored.id();

    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let mut harness = LoopHarness::root_resumed_with_rules(
        dir,
        store,
        id,
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    // Any command that produces a snapshot proves the loop is running past activation.
    harness.send(Action::SetModel("openai/probe".parse().unwrap()));
    harness
        .session_until(|session| {
            crate::agent::agent_loop::harness::shown_model(session)
                .is_some_and(|model| model.model() == "probe")
        })
        .await;
    assert!(harness.session().yolo());
    assert_eq!(
        permissions.evaluate(UNREADABLE, DefaultRules::Apply),
        Verdict::Refused(crate::agent::shell_permissions::RefusalReason::Unreadable)
    );
}

#[tokio::test]
async fn a_child_follows_a_root_toggle_on_its_next_call() {
    let workspace = tempfile::tempdir().unwrap();
    let (root, permissions) = root_with_rules(ShellRules::default(), ShellRules::default());
    let (mut child, stream) = child_with_real_shell(workspace.path(), &permissions).await;

    accepted(root.request(Action::SetYolo(true))).await;
    call_events(
        &stream,
        &[("shell", "touch made_by_child"), ("shell", UNREADABLE)],
    );
    done(&stream);

    let mut prompted = false;
    let session = child
        .session_until(|event| {
            prompted |= offered(event).is_some();
            shell_status(event, "touch made_by_child") == Some(ToolItemStatus::Completed)
                && failed_with_yolo_refused(event, UNREADABLE)
        })
        .await;
    assert!(!prompted, "under yolo the child never asks");
    assert!(workspace.path().join("made_by_child").exists());
    assert!(failed_with_yolo_refused(&session, UNREADABLE));

    child.run_ended().await.unwrap();
}

#[tokio::test]
async fn setting_yolo_twice_publishes_once() {
    let (harness, _permissions) = root_with_rules(ShellRules::default(), ShellRules::default());
    let Reply::Accepted { seqs, .. } = accepted(harness.request(Action::SetYolo(true))).await
    else {
        unreachable!()
    };
    assert!(!seqs.is_empty(), "the first toggle is committed");
    let published = harness.session();
    assert!(published.yolo());

    let Reply::Accepted { seqs, .. } = accepted(harness.request(Action::SetYolo(true))).await
    else {
        unreachable!()
    };
    assert!(seqs.is_empty(), "the repeat committed nothing");
    assert!(
        harness.session().same(&published),
        "the repeat published nothing"
    );
}

#[tokio::test]
async fn yolo_sent_to_a_child_is_rejected_as_child_not_waiting() {
    let (harness, _permissions, child) = root_with_running_child().await;
    let reply = harness.request_to(child, Action::SetYolo(true));
    assert_eq!(rejection_of(reply).await, Some(Rejection::ChildNotWaiting));
    assert!(!harness.session().yolo());

    harness.send_command(Command::Shutdown);
}

#[tokio::test]
async fn turning_yolo_off_prompts_for_the_next_unmatched_call() {
    let mut yolo = yolo_loop();
    yolo.set_yolo(true).await;
    yolo.set_yolo(false).await;
    let _stream = yolo.issue(&[UNREADABLE]).await;

    let session = yolo
        .harness
        .session_until(|session| offered(session).is_some())
        .await;
    let waiting = offered(&session).unwrap();
    assert_eq!(waiting[0].request.details["command"], UNREADABLE);
    assert_eq!(
        shell_status(&session, UNREADABLE),
        Some(ToolItemStatus::AwaitingApproval)
    );
}

#[tokio::test]
async fn a_new_session_starts_with_yolo_off() {
    let mut yolo = yolo_loop();
    yolo.set_yolo(true).await;
    let old = yolo.harness.session().id();

    let reply = yolo.harness.request(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/clear".into(),
    });
    let Reply::Accepted { outcome, .. } = accepted(reply).await else {
        unreachable!()
    };
    assert_eq!(outcome, Some(Outcome::NewSession { session_id: None }));
    let fresh = yolo.harness.session_until(|s| s.id() != old).await;
    assert!(!fresh.yolo());

    let _stream = yolo.issue(&[UNREADABLE]).await;
    let session = yolo
        .harness
        .session_until(|session| offered(session).is_some())
        .await;
    assert_eq!(
        shell_status(&session, UNREADABLE),
        Some(ToolItemStatus::AwaitingApproval)
    );
}

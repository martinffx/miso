//! A Subagent's loop on a later Assignment: it runs, settles from the turns since the Assignment
//! began, and a stop ends it. Each test reopens a stored Subagent whose first Assignment ended, as
//! a message to an idle Subagent does.

use super::harness::follower::Follower;
use super::harness::{ChannelProvider, HoldTool, RootCommands, root_channel, seed};
use super::*;
use crate::agent_loop::queue_message;
use crate::child_settings::ChildSettings;
use miso_core::project::Project;
use miso_core::projection::PromptProjection;
use miso_core::protocol::{Message, Sender};
use miso_core::provider::types::{ProviderError, ProviderEvent, StopReason};
use miso_core::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome, UserMessage,
    UserTurnStatus, apply_certain_decider, apply_decider,
};
use miso_session::SessionStore;
use miso_session::StartupSessionMode;
use miso_tools::SharedAdmission;
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;
use tokio::task::JoinHandle;
use uuid::Uuid;

const ASSIGNMENT: &str = "Inspect the code";

/// Replays one scripted stream per call and records each prompt. A call past the script never
/// yields, so a loop that starts one too many hangs where the test can see it.
struct Script {
    calls: Mutex<VecDeque<Vec<ProviderEvent>>>,
    prompts: Arc<Mutex<Vec<PromptProjection>>>,
}

impl Script {
    fn new(calls: Vec<Vec<ProviderEvent>>) -> (Self, Arc<Mutex<Vec<PromptProjection>>>) {
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let script = Self {
            calls: Mutex::new(calls.into()),
            prompts: prompts.clone(),
        };
        (script, prompts)
    }
}

impl Provider for Script {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.prompts.lock().unwrap().push(prompt.clone());
        match self.calls.lock().unwrap().pop_front() {
            Some(events) => Box::pin(futures::stream::iter(events)),
            None => Box::pin(futures::stream::pending()),
        }
    }
}

fn says(text: &str) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::TextDelta(text.into()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

fn store() -> (tempfile::TempDir, SessionStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    (dir, store)
}

fn settings(tools: ToolRegistry) -> ChildSettings {
    ChildSettings {
        call_settings: CallSettings::on_openai(),
        mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
        instructions: InstructionSet::default(),
        tools,
    }
}

/// Runs the child loop on `live` and returns the commands that reach it.
fn run(
    live: LiveSession,
    provider: impl Provider + Send + Sync + 'static,
    tools: ToolRegistry,
) -> (RootCommands, JoinHandle<Result<Session, AgentError>>) {
    let (commands, rx) = root_channel(live.session().id());
    let task = tokio::spawn(child_task(
        rx,
        provider,
        live,
        settings(tools),
        ToolLimits::default(),
        SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
        miso_core::shell_permissions::ShellPermissions::prompt_always(),
        None,
    ));
    (commands, task)
}

async fn ends(task: JoinHandle<Result<Session, AgentError>>) -> Session {
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("the child loop ends")
        .unwrap()
        .unwrap()
}

fn stop() -> Action {
    Action::Cancel {
        turn_id: Uuid::nil(),
    }
}

/// A Subagent whose first Assignment ended with `answer`, stored and closed. Returns its root and id.
async fn answered_once(store: &SessionStore, answer: &str) -> (Uuid, Uuid) {
    let parent = Uuid::new_v4();
    let session = Session::delegated_from(
        Session::default(),
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: ASSIGNMENT.into(),
            },
            "inspection".into(),
        ),
    );
    let id = session.id();
    let live = LiveSession::start_child(store.clone(), session).unwrap();
    let (provider, _) = Script::new(vec![says(answer)]);
    let (_commands, task) = run(live, provider, ToolRegistry::default());
    let ended = ends(task).await;
    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Completed {
            response: answer.into()
        })
    );
    (parent, id)
}

/// Reopens the Subagent and opens its next Assignment with `message`: Ready, as main's message is,
/// or, with `ready` false, Pending, as a user's will be until its `@file` references are read.
fn messaged(
    store: &SessionStore,
    (parent, id): (Uuid, Uuid),
    message: &str,
    ready: bool,
) -> LiveSession {
    let mut live = LiveSession::reopen_child(store.clone(), parent, id).unwrap();
    live.change(|draft| {
        draft.apply_decider(|s| s.open_assignment()).unwrap();
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(message)))
            .unwrap();
        if ready {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap();
        }
    });
    live
}

fn assistant_texts(session: &Session) -> Vec<String> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .map(|turn| turn.response_text())
        .collect()
}

#[tokio::test]
async fn a_second_assignment_answers_its_message_and_returns_only_its_own_text() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let live = messaged(&store, child, "and the tests?", true);
    let (provider, prompts) = Script::new(vec![says("second answer")]);

    let (_commands, task) = run(live, provider, ToolRegistry::default());
    let ended = ends(task).await;

    let delegation = ended.delegation().unwrap();
    assert_eq!(delegation.assignment_number(), 1);
    assert_eq!(
        delegation.outcome(),
        Some(&RunOutcome::Completed {
            response: "second answer".into()
        })
    );
    assert_eq!(
        assistant_texts(&ended),
        ["first answer", "second answer"],
        "one Assistant Turn per provider call"
    );
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    let sent = format!("{:?}", prompts[0].turns());
    for expected in [ASSIGNMENT, "first answer", "and the tests?"] {
        assert!(sent.contains(expected), "{expected} is in the prompt");
    }
}

#[tokio::test]
async fn a_stop_before_the_first_provider_event_settles_as_cancelled_with_no_earlier_text() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let live = messaged(&store, child, "and the tests?", true);
    let (calls_tx, mut calls) = mpsc::unbounded_channel();

    let (commands, task) = run(live, ChannelProvider(calls_tx), ToolRegistry::default());
    let _open_stream = tokio::time::timeout(Duration::from_secs(3), calls.recv())
        .await
        .unwrap()
        .unwrap();
    commands.send(stop()).unwrap();
    let ended = ends(task).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Cancelled {
            incomplete_response: String::new()
        })
    );
    assert_eq!(assistant_texts(&ended), ["first answer"]);
    assert!(
        ended.has_ready_user_turn(),
        "the message waits for the next Assignment"
    );
}

/// Never opens its stream: the call stays in `Starting`.
struct NeverOpens(Arc<tokio::sync::Notify>);

impl Provider for NeverOpens {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.0.notify_one();
        futures::future::pending().await
    }
}

#[tokio::test]
async fn a_stop_before_the_stream_opens_keeps_the_message_queued() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let live = messaged(&store, child, "and the tests?", true);
    let called = Arc::new(tokio::sync::Notify::new());

    let (commands, task) = run(live, NeverOpens(called.clone()), ToolRegistry::default());
    tokio::time::timeout(Duration::from_secs(3), called.notified())
        .await
        .unwrap();
    commands.send(stop()).unwrap();
    let ended = ends(task).await;

    assert!(matches!(
        ended.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(
        ended.has_ready_user_turn(),
        "the message waits for the next Assignment"
    );
}

#[tokio::test]
async fn a_message_whose_file_cannot_be_read_does_not_return_the_previous_answer() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    // No `read` tool is registered, so the reference fails and the turn is restored.
    let live = messaged(&store, child, "see @missing.txt", false);
    let (provider, prompts) = Script::new(Vec::new());

    let (_commands, task) = run(live, provider, ToolRegistry::default());
    let ended = ends(task).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Cancelled {
            incomplete_response: String::new()
        })
    );
    assert!(prompts.lock().unwrap().is_empty(), "nothing was asked");
}

/// Queues one more message behind the reopened Subagent's, still Pending.
fn also_asks(live: &mut LiveSession, message: &str) {
    live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(message)))
            .unwrap();
    });
}

#[tokio::test]
async fn steering_and_then_stopping_ends_the_assignment_and_keeps_the_queued_message() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let mut live = messaged(&store, child, "work on it", true);
    // The second message reads `@notes.txt` through a read the test holds, so it is not yet queued.
    also_asks(&mut live, "see @notes.txt");
    let read = Arc::new(HoldTool::new("read"));
    let mut tools = ToolRegistry::default();
    tools
        .register_all(vec![read.clone() as Arc<dyn miso_core::tool::Tool>])
        .unwrap();
    let mut view = Follower::attach(live.feed_handle());
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let (commands, task) = run(live, ChannelProvider(calls_tx), tools);
    let stream = tokio::time::timeout(Duration::from_secs(3), calls.recv())
        .await
        .unwrap()
        .unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    read.entered.notified().await;
    read.release.notify_one();
    view.session_until(|session| session.has_ready_user_turn())
        .await;

    commands.send(stop()).unwrap();
    let ended = ends(task).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Cancelled {
            incomplete_response: "partial".into()
        })
    );
    assert!(
        calls.try_recv().is_err(),
        "no call starts for the queued message"
    );
    assert!(
        ended.has_ready_user_turn(),
        "it waits for the next Assignment"
    );
}

#[tokio::test]
async fn a_child_runs_only_an_open_assignment() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let (parent, id) = child;
    let mut reopened = LiveSession::reopen_child(store.clone(), parent, id).unwrap();
    // Settled, with a message queued: nothing opened an Assignment for it.
    reopened.change(|draft| {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("late")))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
    });
    assert!(refused(reopened).await);

    // Open with nothing left to do, as a stop of Miso can leave it: it settles without a call.
    let (parent, id) = answered_once(&store, "first answer").await;
    let mut reopened = LiveSession::reopen_child(store.clone(), parent, id).unwrap();
    reopened.change(|draft| draft.apply_decider(|s| s.open_assignment()).unwrap());
    let (provider, prompts) = Script::new(Vec::new());
    let (_commands, task) = run(reopened, provider, ToolRegistry::default());
    let ended = ends(task).await;
    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Cancelled {
            incomplete_response: String::new()
        })
    );
    assert!(prompts.lock().unwrap().is_empty());
}

/// Whether the child loop refuses to run on `live`, without a provider call.
async fn refused(live: LiveSession) -> bool {
    let (provider, prompts) = Script::new(Vec::new());
    let (_commands, task) = run(live, provider, ToolRegistry::default());
    let refused = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .is_err();
    prompts.lock().unwrap().is_empty() && refused
}

#[tokio::test]
async fn a_stream_failure_ends_the_assignment_as_failed_and_keeps_the_queued_message() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let mut live = messaged(&store, child, "work on it", true);
    // The second message reads `@notes.txt` through a read the test holds, so it is not yet queued.
    also_asks(&mut live, "see @notes.txt");
    let read = Arc::new(HoldTool::new("read"));
    let mut tools = ToolRegistry::default();
    tools
        .register_all(vec![read.clone() as Arc<dyn miso_core::tool::Tool>])
        .unwrap();
    let mut view = Follower::attach(live.feed_handle());
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let (_commands, task) = run(live, ChannelProvider(calls_tx), tools);
    let stream = tokio::time::timeout(Duration::from_secs(3), calls.recv())
        .await
        .unwrap()
        .unwrap();
    stream
        .send(ProviderEvent::TextDelta("partial".into()))
        .unwrap();
    read.entered.notified().await;
    read.release.notify_one();
    view.session_until(|session| session.has_ready_user_turn())
        .await;

    stream
        .send(ProviderEvent::Error(ProviderError::Internal(
            "provider failed".into(),
        )))
        .unwrap();
    let ended = ends(task).await;

    assert!(
        matches!(
            ended.delegation().unwrap().outcome(),
            Some(RunOutcome::Failed { incomplete_response, .. }) if incomplete_response == "partial"
        ),
        "{:?}",
        ended.delegation().unwrap().outcome()
    );
    assert!(
        calls.try_recv().is_err(),
        "no call starts for the queued message"
    );
    assert!(
        ended.has_ready_user_turn(),
        "it waits for the next Assignment"
    );
}

/// Queues a message that a crash found reading its `@file` references.
fn queue_materializing(session: &mut Session) {
    let turn = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new("see @notes.txt"))
    })
    .unwrap();
    apply_decider(session, |s| s.start_user_turn_materialization(turn)).unwrap();
}

/// Queues a message that a crash found sent to the provider with no answer yet.
fn queue_submitting(session: &mut Session) {
    let turn = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new("an earlier question"))
    })
    .unwrap();
    apply_decider(session, |s| s.mark_user_turn_ready(turn)).unwrap();
    apply_certain_decider(session, |s| s.select_ready_user_turns());
}

/// Queues a message main sent, Ready, as a crash after its commit found it.
fn queue_ready(session: &mut Session) {
    let turn = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new("an earlier steer"))
    })
    .unwrap();
    apply_decider(session, |s| s.mark_user_turn_ready(turn)).unwrap();
}

/// A Subagent whose first Assignment was open with a message queued by `queue` when Miso crashed,
/// stored, then recovered by its root's next start. Returns its root and id.
async fn crashed_with_a_queued_message(
    store: &SessionStore,
    queue: fn(&mut Session),
) -> (Uuid, Uuid) {
    let root = Session::default();
    seed(store, &root);
    let mut child = Session::delegated_from(
        Session::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: ASSIGNMENT.into(),
            },
            "inspection".into(),
        ),
    );
    queue(&mut child);
    let id = child.id();
    LiveSession::start_child(store.clone(), child)
        .unwrap()
        .close()
        .await
        .unwrap();
    LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id()))
        .unwrap()
        .close()
        .await
        .unwrap();
    (root.id(), id)
}

/// Returns the prompt the next Assignment's call was sent.
async fn next_assignment_completes_after_a_crash(queue: fn(&mut Session)) -> String {
    let (_dir, store) = store();
    let child = crashed_with_a_queued_message(&store, queue).await;
    let live = messaged(&store, child, "and now?", true);
    let (provider, prompts) = Script::new(vec![says("answer")]);

    let (_commands, task) = run(live, provider, ToolRegistry::default());
    let ended = ends(task).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Completed {
            response: "answer".into()
        })
    );
    format!("{:?}", prompts.lock().unwrap()[0])
}

#[tokio::test]
async fn a_message_a_crash_left_materializing_does_not_stop_the_next_assignment_completing() {
    next_assignment_completes_after_a_crash(queue_materializing).await;
}

#[tokio::test]
async fn a_message_a_crash_left_submitting_does_not_stop_the_next_assignment_completing() {
    next_assignment_completes_after_a_crash(queue_submitting).await;
}

#[tokio::test]
async fn a_message_a_crash_left_ready_is_sent_once_with_the_next_assignment() {
    let prompt = next_assignment_completes_after_a_crash(queue_ready).await;
    assert_eq!(prompt.matches("an earlier steer").count(), 1, "{prompt}");
}

#[tokio::test]
async fn a_message_kept_by_an_early_stop_is_sent_with_the_next_assignment() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let live = messaged(&store, child, "and the tests?", true);
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let (commands, task) = run(live, ChannelProvider(calls_tx), ToolRegistry::default());
    let _open_stream = tokio::time::timeout(Duration::from_secs(3), calls.recv())
        .await
        .unwrap()
        .unwrap();
    commands.send(stop()).unwrap();
    ends(task).await;

    let live = messaged(&store, child, "and the docs?", true);
    let (provider, prompts) = Script::new(vec![says("second answer")]);
    let (_commands, task) = run(live, provider, ToolRegistry::default());
    ends(task).await;

    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    let sent = format!("{:?}", prompts[0].turns());
    for expected in ["and the tests?", "and the docs?"] {
        assert_eq!(sent.matches(expected).count(), 1, "{expected}: {sent}");
    }
}

/// Runs the Subagent's next Assignment on a message that loads `@notes.txt` through a read the
/// test holds, sends the stop while the read is still in flight, and returns the settled Session.
async fn stopped_while_loading(store: &SessionStore, child: (Uuid, Uuid)) -> Session {
    let live = messaged(store, child, "look at @notes.txt", false);
    let read = Arc::new(HoldTool::new("read"));
    let mut tools = ToolRegistry::default();
    tools
        .register_all(vec![read.clone() as Arc<dyn miso_core::tool::Tool>])
        .unwrap();
    let (commands, task) = run(live, Script::new(Vec::new()).0, tools);
    tokio::time::timeout(Duration::from_secs(3), read.entered.notified())
        .await
        .unwrap();
    commands.send(stop()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), read.signalled.notified())
        .await
        .unwrap();
    read.release.notify_one();
    ends(task).await
}

#[tokio::test]
async fn a_stop_during_a_load_keeps_the_message_materializing_for_the_next_assignment() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    let ended = stopped_while_loading(&store, child).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Cancelled {
            incomplete_response: String::new()
        })
    );
    let kept = ended
        .turns()
        .iter()
        .find_map(|turn| turn.as_user())
        .expect("the loading message is kept, not removed");
    assert_eq!(kept.text(), "look at @notes.txt");
    assert_eq!(kept.status(), UserTurnStatus::Materializing);
    assert!(
        ended.has_unanswered_user_turn(),
        "the message is still unanswered"
    );
    assert!(
        ended.pending_restorations().is_empty(),
        "no restoration is queued for the Composer"
    );
}

/// Reopens the Subagent, opens its next Assignment, and delivers the user's loading `message`
/// there, as a restart by a message does: it joins the kept Materializing turn.
fn restarted_with(store: &SessionStore, (parent, id): (Uuid, Uuid), message: &str) -> LiveSession {
    let mut live = LiveSession::reopen_child(store.clone(), parent, id).unwrap();
    let message = Message {
        id: Uuid::new_v4(),
        text: message.into(),
        from: Sender::User { skill: None },
    };
    live.change(|draft| {
        draft.apply_decider(|s| s.open_assignment()).unwrap();
        queue_message(draft, &message, None).unwrap();
    });
    live
}

#[tokio::test]
async fn the_next_assignment_loads_the_kept_message_and_answers_it() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    stopped_while_loading(&store, child).await;

    let live = restarted_with(&store, child, "also @notes.txt");
    let read = Arc::new(HoldTool::new("read"));
    let mut tools = ToolRegistry::default();
    tools
        .register_all(vec![read.clone() as Arc<dyn miso_core::tool::Tool>])
        .unwrap();
    let (provider, prompts) = Script::new(vec![says("second answer")]);
    let (_commands, task) = run(live, provider, tools);
    tokio::time::timeout(Duration::from_secs(3), read.entered.notified())
        .await
        .unwrap();
    read.release.notify_one();
    let ended = ends(task).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Completed {
            response: "second answer".into()
        })
    );
    let kept = ended
        .turns()
        .iter()
        .find_map(|turn| turn.as_user())
        .expect("the kept turn");
    assert_eq!(kept.text(), "look at @notes.txt\n\nalso @notes.txt");
    assert_eq!(
        kept.status(),
        UserTurnStatus::Done,
        "answered in this Assignment"
    );
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1, "one call carries the kept message");
    let sent = format!("{:?}", prompts[0].turns());
    for expected in ["look at @notes.txt", "also @notes.txt", "held"] {
        assert!(
            sent.contains(expected),
            "{expected} is in the prompt: {sent}"
        );
    }
}

#[tokio::test]
async fn a_kept_message_and_newer_plain_text_are_answered_together() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    stopped_while_loading(&store, child).await;

    let live = restarted_with(&store, child, "newer text");
    let read = Arc::new(HoldTool::new("read"));
    let mut tools = ToolRegistry::default();
    tools
        .register_all(vec![read.clone() as Arc<dyn miso_core::tool::Tool>])
        .unwrap();
    let (provider, prompts) = Script::new(vec![says("both answered")]);
    let (_commands, task) = run(live, provider, tools);
    tokio::time::timeout(Duration::from_secs(3), read.entered.notified())
        .await
        .unwrap();
    assert!(prompts.lock().unwrap().is_empty(), "the kept one loads");
    read.release.notify_one();
    let ended = ends(task).await;

    assert_eq!(
        ended.delegation().unwrap().outcome(),
        Some(&RunOutcome::Completed {
            response: "both answered".into()
        })
    );
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 1);
    let sent = format!("{:?}", prompts[0].turns());
    let at = |text: &str| sent.find(text).unwrap_or_else(|| panic!("{text}: {sent}"));
    assert!(at("look at @notes.txt") < at("newer text"));
}

#[tokio::test]
async fn a_loading_message_after_plain_text_does_not_go_ahead_of_it() {
    let (_dir, store) = store();
    let child = answered_once(&store, "first answer").await;
    stopped_while_loading(&store, child).await;

    let mut live = restarted_with(&store, child, "newer text");
    let last = Message {
        id: Uuid::new_v4(),
        text: "and @more.txt".into(),
        from: Sender::User { skill: None },
    };
    live.change(|draft| queue_message(draft, &last, None).map(drop).unwrap());
    let read = Arc::new(HoldTool::new("read"));
    let mut tools = ToolRegistry::default();
    tools
        .register_all(vec![read.clone() as Arc<dyn miso_core::tool::Tool>])
        .unwrap();
    let (provider, prompts) = Script::new(vec![says("answered"), says("answered")]);
    let (_commands, task) = run(live, provider, tools);
    let released = tokio::spawn(async move {
        loop {
            read.release.notify_waiters();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    ends(task).await;
    released.abort();

    let prompts = prompts.lock().unwrap();
    // Its own load may end after the call that sends the first two; the last call holds all three.
    let sent = format!("{:?}", prompts.last().unwrap().turns());
    let at = |text: &str| sent.find(text).unwrap_or_else(|| panic!("{text}: {sent}"));
    assert!(at("look at @notes.txt") < at("newer text"), "{sent}");
    assert!(at("newer text") < at("and @more.txt"), "{sent}");
}

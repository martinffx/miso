//! Main's side of delivering a message to a Subagent: it confirms a finished Subagent only once
//! its own log holds the result, and a drain leaves a message deliverable.

use super::*;
use crate::agent::agent_loop::harness::CountingProvider;
use crate::agent::definitions::AgentCatalog;
use crate::agent::live_session::SharedReplies;
use crate::agent::live_session::attach::ChildFeeds;
use crate::agent::live_session::{LiveSession, StartupSessionMode};
use crate::agent::protocol::{Command, Message};
use crate::agent::subagents::delivery::{Delivery, answered};
use crate::agent::subagents::{CoordinatorConfig, SpawnRequest};
use crate::agent::types::UserMessage;
use crate::config::ToolLimits;
use crate::instructions::InstructionSet;
use crate::project::Project;
use crate::session_store::SessionStore;
use crate::tool::{SharedAdmission, ToolRegistry};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

/// Delivers `message` to Subagent `id` and answers at once: the coordinator's `deliver` seam is
/// test-only, so the tests build it on production `begin_delivery` here.
async fn deliver(
    handle: &crate::agent::subagents::SubagentHandle,
    id: uuid::Uuid,
    message: Message,
) -> Delivery {
    answered(handle.begin_delivery(id, message)).await
}

struct Rig {
    store: SessionStore,
    live: LiveSession,
    role: LoopRole,
    calls: Arc<AtomicUsize>,
    /// Last, so the directory outlives the log the Live Session replays when it drops.
    _dir: tempfile::TempDir,
}

fn context() -> LaunchContext {
    LaunchContext {
        settings: CallSettings::default(),
        mode: crate::prompt::PromptModeRegistry::built_in()
            .get("code")
            .unwrap()
            .clone(),
        instructions: InstructionSet::default(),
        tools: Arc::new(ToolRegistry::default()),
    }
}

/// A root whose log is open, with a real coordinator over Subagents that answer every call.
async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_owned(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let mut live = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("hello")))
            .unwrap();
    });
    live.flush().await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let factory: CoordinatorFactory = {
        let (store, calls) = (store.clone(), calls.clone());
        Box::new(move |root| {
            let config = CoordinatorConfig {
                env: crate::project::ClientEnv::default(),
                models: crate::model_catalog::ModelCatalog::empty(),
                delegating_session_id: root,
                store: store.clone(),
                catalog: Arc::new(AgentCatalog::default()),
                limits: ToolLimits::default(),
                admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
                max_concurrent: 4,
                shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                auto_approval: None,
            };
            let calls = calls.clone();
            SubagentCoordinator::start_with(
                config,
                move |_| {
                    let calls = calls.clone();
                    async move { Ok(Arc::new(CountingProvider(calls))) }
                },
                ChildFeeds::default(),
            )
        })
    };
    let children = RootSubagents::new(live.session().id(), factory);
    Rig {
        _dir: dir,
        store,
        live,
        role: LoopRole::Root(Some(children)),
        calls,
    }
}

impl Rig {
    fn children(&mut self) -> &mut RootSubagents {
        self.role.root_subagents_mut().unwrap()
    }

    /// Launches a Subagent and returns it, with the `Finished` event it sends.
    async fn run_one(&mut self) -> (uuid::Uuid, ChildEvent) {
        let request = SpawnRequest {
            definition: "general".into(),
            assignment: "inspect".into(),
            label: "inspection".into(),
            spawn_tool_call_id: "call-1".into(),
        };
        let id = self
            .children()
            .owner
            .handle()
            .spawn(request, context())
            .await
            .unwrap()
            .child_session_id;
        loop {
            let event = tokio::time::timeout(WAIT, self.children().recv_event())
                .await
                .expect("the Subagent finishes")
                .unwrap();
            if matches!(event, ChildEvent::Finished { .. }) {
                return (id, event);
            }
        }
    }

    /// What main does at the top of its loop: hands the coordinator the launch context.
    async fn refresh(&mut self) {
        let session = self.live.session().clone();
        self.children()
            .refresh(&session, context(), HashMap::new())
            .await
            .unwrap();
    }

    /// Ends the Subagents' loops while the directory of their logs still exists.
    async fn finish(self) {
        if let LoopRole::Root(Some(children)) = self.role {
            children.shutdown().await.unwrap();
        }
    }

    fn message(text: &str) -> Message {
        Message {
            id: uuid::Uuid::new_v4(),
            text: text.into(),
            from: crate::agent::protocol::Sender::Main,
        }
    }

    /// Waits for what became of `message` after it was held.
    async fn settled(&mut self, message: &Message) -> crate::agent::subagents::Settlement {
        loop {
            let event = tokio::time::timeout(WAIT, self.children().recv_event())
                .await
                .expect("the held message settles")
                .unwrap();
            if let ChildEvent::MessageSettled {
                message_id,
                outcome,
                ..
            } = event
                && message_id == message.id
            {
                return outcome;
            }
        }
    }
}

#[tokio::test]
async fn a_subagent_opens_no_assignment_before_its_result_is_flushed_to_mains_log() {
    let mut rig = rig().await;
    let (id, finished) = rig.run_one().await;
    let root = rig.live.session().id();
    let pause = rig.live.log_for_test().pause_writer_for_test();
    forward_and_wake(&mut rig.role, finished, &mut rig.live, &LoopRules::None);
    rig.refresh().await;
    let held = Rig::message("MSG-LATER");
    // Let the task that would confirm run as far as it can before the message is sent.
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }

    // Main has the result in memory, but its log writer has not written it: no confirmation.
    let handle = rig.children().owner.handle();
    let delivery = deliver(&handle, id, held.clone()).await;
    assert_eq!(delivery, Delivery::Held);
    assert_eq!(
        rig.calls.load(Ordering::SeqCst),
        1,
        "no second Assignment yet"
    );

    drop(pause);
    assert_eq!(rig.settled(&held).await, Ok(()));
    let on_disk = crate::session_store::log::replay_log(&rig.store.log_path(root))
        .unwrap()
        .unwrap();
    assert!(
        on_disk
            .turns()
            .iter()
            .any(|turn| matches!(&**turn, crate::agent::types::Turn::DelegatedResult(_))),
        "the first result was in main's log when the next Assignment opened"
    );
    rig.finish().await;
}

#[tokio::test]
async fn a_drain_while_main_still_flushes_a_result_does_not_release_its_subagent() {
    let mut rig = rig().await;
    let (id, finished) = rig.run_one().await;
    let pause = rig.live.log_for_test().pause_writer_for_test();
    forward_and_wake(&mut rig.role, finished, &mut rig.live, &LoopRules::None);
    rig.refresh().await;
    // Let the task that confirms run as far as it can: it waits for the paused writer.
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }

    // What Ctrl-C does while main's log has not yet written the result.
    let Rig { role, live, .. } = &mut rig;
    drain_children(role.root_subagents_mut(), live, &LoopRules::None)
        .await
        .unwrap();
    let held = Rig::message("MSG-LATER");
    let handle = rig.children().owner.handle();
    let delivery = deliver(&handle, id, held.clone()).await;

    assert_eq!(delivery, Delivery::Held, "the result is not in main's log");
    assert_eq!(rig.calls.load(Ordering::SeqCst), 1);
    drop(pause);
    assert_eq!(rig.settled(&held).await, Ok(()));
    let on_disk =
        crate::session_store::log::replay_log(&rig.store.log_path(rig.live.session().id()))
            .unwrap()
            .unwrap();
    assert!(
        on_disk
            .turns()
            .iter()
            .any(|turn| matches!(&**turn, crate::agent::types::Turn::DelegatedResult(_))),
        "the first result was in main's log when the next Assignment opened"
    );
    rig.finish().await;
}

#[tokio::test]
async fn after_a_drain_a_message_to_an_idle_subagent_still_starts_it() {
    let mut rig = rig().await;
    let (id, finished) = rig.run_one().await;
    rig.refresh().await;
    let rules = LoopRules::None;

    // What Ctrl-C does: the drain takes in what ended, flushes main's log and confirms it.
    let (events, unread) = mpsc::unbounded_channel();
    events.send(finished).unwrap();
    rig.children().replace_events(unread);
    let Rig { role, live, .. } = &mut rig;
    drain_children(role.root_subagents_mut(), live, &rules)
        .await
        .unwrap();
    assert!(rig.children().binding().read().unwrap().is_none());
    let handle = rig.children().owner.handle();
    let delivery = deliver(&handle, id, Rig::message("MSG-AFTER-STOP")).await;

    assert_eq!(delivery, Delivery::Started);
    rig.finish().await;
}

#[test]
fn a_loop_that_stopped_reading_hands_a_message_back_and_indexes_no_refusal() {
    let (_dir, live) = {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(
            dir.path().to_owned(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        (
            dir,
            LiveSession::start_mode(store, StartupSessionMode::New).unwrap(),
        )
    };
    let handoff = ChildHandoff {
        servicing: Arc::new(AtomicBool::new(false)),
        replies: SharedReplies::default(),
        handed_back: Default::default(),
        start: Vec::new(),
    };
    let message = Rig::message("MSG-UNREAD");

    answer_drained(Command::Deliver(message.clone()), &live, Some(&handoff));

    assert_eq!(*handoff.handed_back.lock().unwrap(), vec![message]);
    assert!(handoff.replies.lock().unwrap().is_empty());
}

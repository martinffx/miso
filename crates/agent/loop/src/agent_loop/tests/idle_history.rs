//! A loop that has been idle for the TTL drops its history, and reads it back on access.
use super::super::harness::RootOptions;
use super::super::submission_tests::{finished_call, pending_approval};
use super::*;
use crate::agent_loop::RootClose;
use crate::config_owner::ConfigOwner;
use crate::fake_providers::FakeProviders;
use miso_core::acp::{AcpClient, Conversation, PromptEnd, Update};
use miso_core::config::{ConfigState, ModelNames, ProviderTable, SettingKey};
use miso_core::protocol::{Action, Decision, Reply, SubmissionId};
use miso_core::provider::types::StopReason;
use miso_core::session_cache::TTL;
use miso_core::tool::Tool;
use miso_core::types::TurnId;
use std::sync::Weak;
use std::time::Duration;

/// One model call: what the model was sent, and the sender of what it answers.
struct Call {
    prompt: String,
    answer: mpsc::UnboundedSender<ProviderEvent>,
}

struct Recorded(mpsc::UnboundedSender<Call>);

impl Provider for Recorded {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        prompt: &miso_core::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (answer, events) = mpsc::unbounded_channel();
        let _ = self.0.send(Call {
            prompt: format!("{prompt:?}"),
            answer,
        });
        Box::pin(futures::stream::unfold(events, |mut events| async move {
            events.recv().await.map(|event| (event, events))
        }))
    }
}

struct Idle {
    harness: LoopHarness,
    calls: mpsc::UnboundedReceiver<Call>,
}

fn idle_root(tools: Vec<Arc<dyn Tool>>) -> Idle {
    let (calls_tx, calls) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_options(
        Recorded(calls_tx),
        Arc::new(inert_provider()),
        tools,
        RootOptions::default(),
    );
    Idle { harness, calls }
}

fn submit(text: &str) -> Action {
    Action::SubmitComposer {
        text: text.into(),
        submission_id: SubmissionId::new_v4(),
    }
}

fn answer_text(call: &Call, text: &str) {
    call.answer
        .send(ProviderEvent::TextDelta(text.into()))
        .unwrap();
    call.answer
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
}

async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .expect("timed out")
}

impl Idle {
    async fn call(&mut self) -> Call {
        soon(self.calls.recv()).await.expect("a model call")
    }

    /// Runs one whole turn: `text`, answered with `answer`.
    async fn turn(&mut self, text: &str, answer: &str) {
        let reply = self.harness.request(submit(text));
        let call = self.call().await;
        answer_text(&call, answer);
        soon(reply).await.unwrap();
        self.harness
            .session_until(|s| s.turns_text().contains(answer) && !s.is_executing())
            .await;
    }

    /// A weak hold on the first turn, which no parked turn is.
    fn first_turn(&self) -> Weak<Turn> {
        Arc::downgrade(&self.harness.feed.session().turns()[0])
    }

    fn unloaded(&self) -> bool {
        self.harness.feed.follow().is_none()
    }

    /// Lets the TTL pass until the history is dropped.
    async fn unload(&self) {
        // By the wall clock: a `tokio` timeout would expire with the TTL.
        let started = std::time::Instant::now();
        while !self.unloaded() {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "the history stays loaded"
            );
            pass_ttl().await;
        }
    }

    /// Lets the TTL pass a few times over, for a loop that must keep its history.
    async fn stays_loaded(&self) {
        for _ in 0..5 {
            pass_ttl().await;
            assert!(!self.unloaded(), "the history was dropped");
        }
    }
}

async fn pass_ttl() {
    tokio::time::pause();
    tokio::time::advance(TTL + Duration::from_secs(1)).await;
    tokio::time::resume();
    // The unload waits for the log writer's thread.
    tokio::time::sleep(Duration::from_millis(5)).await;
}

trait TurnsText {
    fn turns_text(&self) -> String;
}

impl TurnsText for Session {
    fn turns_text(&self) -> String {
        format!("{:?}", self.turns())
    }
}

/// A root with an older turn, and a second one parked on the approval of `shell`.
async fn parked_on_approval() -> (Idle, Arc<HoldTool>, ItemId) {
    let shell = Arc::new(HoldTool::new("shell").approval(pending_approval()));
    let mut root = idle_root(vec![shell.clone()]);
    root.turn("one", "first answer").await;
    root.harness.send(submit("two"));
    let call = root.call().await;
    for event in finished_call("shell", r#"{"command":"pwd"}"#) {
        call.answer.send(event).unwrap();
    }
    let session = root
        .harness
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    let item = session.awaiting_approvals()[0].id;
    (root, shell, item)
}

#[tokio::test]
async fn an_idle_root_drops_its_turns_and_the_next_message_sends_them_all() {
    let mut root = idle_root(Vec::new());
    root.turn("one", "first answer").await;
    root.turn("two", "second answer").await;
    // A Client stays attached, with no copy of the turns of its own.
    let mut updates = root.harness.feed.follow().unwrap().updates;
    let first = root.first_turn();

    root.unload().await;
    soon(async {
        while first.upgrade().is_some() {
            while updates.try_recv().is_ok() {}
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;

    root.harness.send(submit("three"));
    let call = root.call().await;
    for text in ["one", "first answer", "two", "second answer", "three"] {
        assert!(call.prompt.contains(text), "{text} is not in the prompt");
    }
}

#[tokio::test]
async fn an_approval_answered_after_the_unload_takes_effect_once() {
    let (mut root, shell, item) = parked_on_approval().await;
    let first = root.first_turn();
    root.unload().await;
    assert!(first.upgrade().is_none());

    let approve = || Action::ToolApproval {
        tool_item_id: item,
        decision: Decision::Approve { note: None },
    };
    let (once, twice) = (
        root.harness.request(approve()),
        root.harness.request(approve()),
    );
    soon(shell.entered.notified()).await;
    assert!(matches!(soon(once).await.unwrap(), Reply::Accepted { .. }));
    assert!(matches!(soon(twice).await.unwrap(), Reply::Rejected { .. }));
    shell.release.notify_one();
    let call = root.call().await;
    assert!(call.prompt.contains("first answer"));
    answer_text(&call, "done");
}

#[tokio::test]
async fn a_question_answered_after_the_unload_takes_effect_once() {
    let mut root = idle_root(vec![Arc::new(miso_tools::QuestionTool::new())]);
    root.turn("one", "first answer").await;
    root.harness.send(submit("ask me"));
    let call = root.call().await;
    let arguments =
        r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Rust"}]}]}"#;
    for event in finished_call("question", arguments) {
        call.answer.send(event).unwrap();
    }
    let session = root
        .harness
        .session_until(|s| !s.asked_questions().is_empty())
        .await;
    let item_id = session.asked_questions()[0].0;
    root.unload().await;

    let decline = || {
        Action::QuestionResponse(miso_core::protocol::QuestionResponse {
            id: miso_core::protocol::QuestionId {
                session_id: session.id(),
                tool_item_id: item_id,
            },
            reply: miso_core::question::QuestionReply::Declined {},
        })
    };
    let (once, twice) = (
        root.harness.request(decline()),
        root.harness.request(decline()),
    );
    assert!(matches!(soon(once).await.unwrap(), Reply::Accepted { .. }));
    assert!(matches!(soon(twice).await.unwrap(), Reply::Rejected { .. }));
    let call = root.call().await;
    assert!(call.prompt.contains("first answer"));
}

#[tokio::test]
async fn a_plan_review_dismissed_after_the_unload_takes_effect_once() {
    let home = tempfile::tempdir().unwrap();
    let (calls_tx, calls) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_options(
        Recorded(calls_tx),
        Arc::new(inert_provider()),
        // The loop runs plan calls itself; the registry only has to offer the name.
        vec![Arc::new(HoldTool::new("plan"))],
        RootOptions {
            env: miso_core::project::ClientEnv::from_vars([("HOME", home.path())]),
            ..RootOptions::default()
        },
    );
    let mut root = Idle { harness, calls };
    let terminal = Arc::new(());
    root.harness
        .send_command(Command::PlanReviews(Arc::downgrade(&terminal)));
    root.harness.send(Action::SetMode("plan".into()));
    root.turn("one", "first answer").await;
    root.harness.send(submit("plan it"));
    let call = root.call().await;
    for arguments in [
        r#"{"action":"write","topic":"test","markdown":"plan"}"#,
        r#"{"action":"request_approval"}"#,
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        call.answer
            .send(ProviderEvent::ToolCallStarted {
                item_id: id.clone(),
                call_id: id.clone(),
                name: "plan".into(),
            })
            .unwrap();
        call.answer
            .send(ProviderEvent::ToolCallArgumentsDone {
                item_id: id,
                arguments: arguments.into(),
            })
            .unwrap();
    }
    call.answer
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    let session = root
        .harness
        .session_until(|s| s.plan_review().is_some())
        .await;
    root.unload().await;

    let dismiss = || Action::PlanDecision {
        session_id: session.id(),
        review_id: session.plan_review().unwrap().review_id,
        decision: miso_core::types::PlanDecision::Dismiss,
    };
    let (once, twice) = (
        root.harness.request(dismiss()),
        root.harness.request(dismiss()),
    );
    assert!(matches!(soon(once).await.unwrap(), Reply::Accepted { .. }));
    assert!(matches!(soon(twice).await.unwrap(), Reply::Rejected { .. }));
}

#[tokio::test]
async fn a_cancel_that_ends_nothing_is_answered_without_the_history() {
    let mut root = idle_root(Vec::new());
    root.turn("one", "first answer").await;
    let latest: TurnId = root.harness.session().turns().back().unwrap().id();
    root.unload().await;

    // Accepted, writing nothing: the history stays dropped.
    let cancelled = root.harness.request(Action::Cancel { turn_id: latest });
    assert!(matches!(
        soon(cancelled).await.unwrap(),
        Reply::Accepted { .. }
    ));
    assert!(root.unloaded());

    // With a read waiting for the load, the Cancel does not wait behind it.
    let (reply, mut read) = mpsc::unbounded_channel();
    root.harness.send_command(Command::Read {
        session_id: root.harness.id,
        reply,
    });
    let cancelled = root.harness.request(Action::Cancel { turn_id: latest });
    assert!(matches!(
        soon(cancelled).await.unwrap(),
        Reply::Accepted { .. }
    ));
    soon(read.recv()).await.unwrap().unwrap();
    assert!(!root.unloaded());
}

#[tokio::test]
async fn requests_that_wait_for_the_load_are_served_in_order_and_once() {
    let mut root = idle_root(Vec::new());
    root.turn("one", "first answer").await;
    root.unload().await;

    let two = root.harness.request(submit("two"));
    let three = root.harness.request(submit("three"));
    assert!(matches!(soon(two).await.unwrap(), Reply::Accepted { .. }));
    assert!(matches!(soon(three).await.unwrap(), Reply::Accepted { .. }));
    let call = root.call().await;
    assert!(call.prompt.contains("two") && !call.prompt.contains("three"));
    answer_text(&call, "second answer");
    let call = root.call().await;
    assert_eq!(
        call.prompt.matches("\"three\"").count(),
        1,
        "{}",
        call.prompt
    );
}

#[tokio::test]
async fn a_load_that_fails_refuses_the_waiting_request_and_the_next_access_tries_again() {
    let mut root = idle_root(Vec::new());
    root.turn("one", "first answer").await;
    root.unload().await;
    let log = root.harness.log_path();
    let written = std::fs::read(&log).unwrap();
    std::fs::write(&log, &written[..written.len() / 2]).unwrap();

    let refused = root.harness.request(submit("two"));
    assert!(matches!(soon(refused).await.unwrap(), Reply::Failed { .. }));
    assert!(root.unloaded());
    assert_eq!(std::fs::read(&log).unwrap(), written[..written.len() / 2]);

    std::fs::write(&log, &written).unwrap();
    root.harness.send(submit("two"));
    let call = root.call().await;
    assert!(call.prompt.contains("first answer"));
}

#[tokio::test]
async fn another_roots_config_save_and_an_attached_client_leave_an_idle_root_unloaded() {
    let dir = tempfile::tempdir().unwrap();
    let state = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        Default::default(),
        &dir.path().join("miso.toml"),
    );
    let owner = ConfigOwner::new(state, ProviderTable::built_in(), ModelNames::default());
    let (calls_tx, calls) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_options(
        Recorded(calls_tx),
        Arc::new(inert_provider()),
        vec![],
        RootOptions {
            config: Some(owner.follow()),
            ..RootOptions::default()
        },
    );
    let mut root = Idle { harness, calls };
    root.turn("one", "first answer").await;
    let _client = root.harness.feed.follow().unwrap();
    root.unload().await;

    let mut saved = (*owner.watch().borrow().saved).clone();
    saved.theme = "dracula".into();
    owner.save(SettingKey::Theme, |_, _| Ok(saved));
    root.harness
        .session_until(|s| {
            s.live()
                .config()
                .is_some_and(|c| c.saved.theme == "dracula")
        })
        .await;

    assert!(root.unloaded());
}

#[tokio::test]
async fn a_running_tool_and_an_open_stream_keep_the_history() {
    let shell = Arc::new(HoldTool::new("shell"));
    let mut root = idle_root(vec![shell.clone()]);
    root.turn("one", "first answer").await;

    root.harness.send(submit("two"));
    let call = root.call().await;
    root.stays_loaded().await;
    for event in finished_call("shell", r#"{"command":"pwd"}"#) {
        call.answer.send(event).unwrap();
    }
    soon(shell.entered.notified()).await;
    root.stays_loaded().await;
    shell.release.notify_one();
    let call = root.call().await;
    answer_text(&call, "done");
    root.unload().await;
}

#[tokio::test]
async fn a_failed_log_write_keeps_the_history() {
    let (calls_tx, _calls) = mpsc::unbounded_channel();
    let (mut harness, faults) = LoopHarness::root_with_writer_faults(
        Recorded(calls_tx),
        Arc::new(inert_provider()),
        vec![],
    );
    faults.fail_write_after(0);
    harness.send(Action::SetMode("plan".into()));
    harness.session_until(|s| s.live().error().is_some()).await;
    let root = Idle {
        harness,
        calls: _calls,
    };

    root.stays_loaded().await;
}

#[tokio::test]
async fn closing_the_commands_ends_an_unloaded_root_without_reading_it() {
    let mut root = idle_root(Vec::new());
    root.turn("one", "first answer").await;
    root.unload().await;
    let log = root.harness.log_path();
    let written = std::fs::read(&log).unwrap();

    root.harness.close_commands();
    let _ = root.harness.run_ended().await;

    assert_eq!(std::fs::read(&log).unwrap(), written);
}

#[tokio::test]
async fn the_last_client_leaving_ends_an_unloaded_root_without_reading_it() {
    let (seats, held) = tokio::sync::watch::channel(1usize);
    let (calls_tx, calls) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_options(
        Recorded(calls_tx),
        Arc::new(inert_provider()),
        vec![],
        RootOptions {
            close: Some(RootClose::new(held, Box::new(|| true))),
            ..RootOptions::default()
        },
    );
    let mut root = Idle { harness, calls };
    root.turn("one", "first answer").await;
    root.unload().await;
    let log = root.harness.log_path();
    let written = std::fs::read(&log).unwrap();

    seats.send_replace(0);
    let _ = root.harness.run_ended().await;

    assert_eq!(std::fs::read(&log).unwrap(), written);
}

/// A root whose Subagent waits on an approval with its turns dropped.
struct ParkedChild {
    root: Idle,
    shell: Arc<HoldTool>,
    child: uuid::Uuid,
    calls: mpsc::UnboundedReceiver<Call>,
    item: ItemId,
}

async fn unloaded_child_parked_on_approval() -> ParkedChild {
    let shell = Arc::new(HoldTool::new("shell").approval(pending_approval()));
    let (calls_tx, calls) = mpsc::unbounded_channel();
    let (child_tx, mut child_calls) = mpsc::unbounded_channel();
    let harness = LoopHarness::root(
        Recorded(calls_tx),
        Arc::new(Recorded(child_tx)),
        vec![shell.clone() as Arc<dyn Tool>],
    );
    let mut root = Idle { harness, calls };
    root.harness.send(submit("delegate"));
    let call = root.call().await;
    for event in finished_call(
        "subagent",
        r#"{"action":"start","description":"inspect","prompt":"inspect"}"#,
    ) {
        call.answer.send(event).unwrap();
    }
    let child = soon(root.harness.child_started(1)).await;
    answer_text(&root.call().await, "delegated");
    let call = soon(child_calls.recv()).await.unwrap();
    for event in finished_call("shell", r#"{"command":"pwd"}"#) {
        call.answer.send(event).unwrap();
    }
    let session = root
        .harness
        .child_until(child, |s| !s.awaiting_approvals().is_empty())
        .await;
    let item = session.awaiting_approvals()[0].id;
    let feed = root.harness.feed.children().get(child).unwrap();

    let started = std::time::Instant::now();
    while feed.follow().is_some() {
        assert!(started.elapsed() < Duration::from_secs(3), "stays loaded");
        pass_ttl().await;
    }
    ParkedChild {
        root,
        shell,
        child,
        calls: child_calls,
        item,
    }
}

#[tokio::test]
async fn a_subagent_parked_on_the_user_drops_its_turns_and_takes_the_approval() {
    let ParkedChild {
        mut root,
        shell,
        child,
        calls: mut child_calls,
        item,
    } = unloaded_child_parked_on_approval().await;

    root.harness.send_to(
        child,
        Action::ToolApproval {
            tool_item_id: item,
            decision: Decision::Approve { note: None },
        },
    );
    soon(shell.entered.notified()).await;
    shell.release.notify_one();
    let call = soon(child_calls.recv()).await.unwrap();
    assert!(call.prompt.contains("inspect"));
    answer_text(&call, "inspected");
    assert!(root.call().await.prompt.contains("inspected"));
}

#[tokio::test]
async fn a_cancel_ends_a_subagent_whose_history_cannot_be_read_back() {
    let ParkedChild {
        mut root, child, ..
    } = unloaded_child_parked_on_approval().await;
    let latest = root.harness.record(root.harness.id).await;
    let latest = latest.turns().back().unwrap().id();
    let log = root.harness.store.child_log_path(root.harness.id, child);
    let written = std::fs::read(&log).unwrap();
    std::fs::write(&log, &written[..written.len() / 2]).unwrap();

    let cancelled = root.harness.request(Action::Cancel { turn_id: latest });
    assert!(matches!(
        soon(cancelled).await.unwrap(),
        Reply::Accepted { .. }
    ));

    // The root goes on, and the damaged log is as it was.
    root.harness.send(submit("two"));
    assert!(root.call().await.prompt.contains("two"));
    assert_eq!(std::fs::read(&log).unwrap(), written[..written.len() / 2]);
}

/// An external agent that answers each prompt at once, and reports what it was prompted with.
struct Echo {
    conversation: Conversation,
    prompts: mpsc::UnboundedSender<String>,
}

type Response<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl AcpClient for Echo {
    fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    fn select_model<'a>(&'a mut self, _: &'a str) -> Response<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn prompt(
        &self,
        text: String,
        updates: mpsc::Sender<Update>,
    ) -> Response<'_, Result<PromptEnd, String>> {
        Box::pin(async move {
            self.prompts.send(text).unwrap();
            updates.send(Update::Text("echoed".into())).await.unwrap();
            Ok(PromptEnd::Finished)
        })
    }

    fn answer(&self, _: uuid::Uuid, _: Option<String>) -> Response<'_, bool> {
        Box::pin(async { false })
    }

    fn cancel(&self) -> Response<'_, ()> {
        Box::pin(async {})
    }

    fn close(self: Box<Self>) -> Response<'static, ()> {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn an_idle_acp_main_drops_its_turns_and_keeps_its_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let mut runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let provider = CallSettings::on_openai().model.provider();
    let conversation: miso_core::types::AcpSessionId =
        String::from("conversation").try_into().unwrap();
    runtime.change(|draft| {
        draft
            .apply_decider(|s| s.bind_acp(provider, conversation.clone()))
            .unwrap();
        miso_session::add_turn(draft, "seed");
    });
    let (id, feed) = (runtime.session().id(), runtime.feed_handle());
    let (prompts_tx, mut prompts) = mpsc::unbounded_channel();
    let client: Box<dyn AcpClient> = Box::new(Echo {
        conversation: Conversation {
            session_id: conversation,
            capabilities: Default::default(),
        },
        prompts: prompts_tx,
    });
    let (commands, input) = mpsc::unbounded_channel();
    let mut config = LoopConfig::new(
        input,
        Ok::<_, String>(client),
        runtime,
        Arc::new(miso_tools::ToolRegistry::default()),
    );
    config.wiring = LoopWiring::<ChannelProvider> {
        admission: Some(miso_tools::SharedAdmission::new(
            NonZeroUsize::new(1).unwrap(),
        )),
        provider_switch: Some(FakeProviders::switch(
            |_| Box::pin(async { Err(AgentError::Other("no provider to build".into())) }),
            Vec::new,
        )),
        ..LoopWiring::default()
    };
    let run = tokio::spawn(crate::agent_loop::acp::run(config));
    let mut client = Follower::attach(feed.clone());
    let prompt = |text: &str| {
        commands.send(Command::request(id, submit(text))).unwrap();
    };

    prompt("one");
    assert!(soon(prompts.recv()).await.unwrap().contains("one"));
    let session = client
        .session_until(|s| s.turns_text().contains("echoed") && !s.is_executing())
        .await;
    let turns = session.turns().len();
    let first = Arc::downgrade(&feed.session().turns()[0]);
    drop((client, session));

    let started = std::time::Instant::now();
    while feed.follow().is_some() {
        assert!(started.elapsed() < Duration::from_secs(3), "stays loaded");
        pass_ttl().await;
    }
    assert!(first.upgrade().is_none());

    prompt("two");
    assert!(soon(prompts.recv()).await.unwrap().contains("two"));
    soon(async {
        while feed.follow().is_none() || feed.session().turns().len() <= turns {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;

    commands.send(Command::Shutdown).unwrap();
    run.await.unwrap().unwrap();
}

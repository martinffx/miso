//! A root whose work a stop of Miso cut off takes it up again when its loop starts. Each test
//! runs one loop to the cut-off point, then starts a second on a copy of the log as it is on
//! disk at that moment, which is what a new Daemon would find.

mod interrupted;
mod parked;
// Beside the coordinator it covers, and here for this module's restart fixtures.
#[path = "../../subagents/resume_tests.rs"]
mod subagents;

use super::durable_start::PromptProvider;
use super::*;
use crate::agent_loop::harness::RootOptions;
use crate::agent_loop::harness::turns::terminal_child;
use miso_core::projection::PromptProjection;
use miso_core::tool::Tool;
use miso_core::types::{Continuation, ResultDeliveryState, RunOutcome, TurnStatus};
use std::time::Duration;

type Call = (PromptProjection, mpsc::UnboundedSender<ProviderEvent>);
type Calls = mpsc::UnboundedReceiver<Call>;

/// Waits for `what`; a timeout names the line that waited.
#[track_caller]
pub(super) fn soon<T>(what: impl Future<Output = T>) -> impl Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        tokio::time::timeout(Duration::from_secs(5), what)
            .await
            .unwrap_or_else(|_| panic!("the event awaited at {caller} never arrived"))
    }
}

fn provider() -> (PromptProvider, Calls) {
    let (calls_tx, calls) = mpsc::unbounded_channel();
    (PromptProvider(calls_tx), calls)
}

async fn next_call(calls: &mut Calls) -> Call {
    soon(calls.recv()).await.unwrap()
}

fn shell_tool() -> Arc<HoldTool> {
    Arc::new(HoldTool::new("shell").approval(shell_approval()))
}

fn tools(tools: &[&Arc<HoldTool>]) -> Vec<Arc<dyn Tool>> {
    tools
        .iter()
        .map(|tool| (*tool).clone() as Arc<dyn Tool>)
        .collect()
}

pub(super) fn done(call: &mpsc::UnboundedSender<ProviderEvent>) {
    call.send(ProviderEvent::Done {
        stop_reason: miso_core::provider::types::StopReason::EndTurn,
    })
    .unwrap();
}

/// Answers `call` with one call of each `(tool, arguments)`; the call ids are `<tool>-<index>`.
fn call_tools(call: &mpsc::UnboundedSender<ProviderEvent>, asked: &[(&str, &str)]) {
    for (index, (name, arguments)) in asked.iter().enumerate() {
        let id = format!("{name}-{index}");
        call.send(ProviderEvent::ToolCallStarted {
            item_id: id.clone(),
            call_id: id.clone(),
            name: (*name).into(),
        })
        .unwrap();
        call.send(ProviderEvent::ToolCallArgumentsDone {
            item_id: id,
            arguments: (*arguments).into(),
        })
        .unwrap();
    }
    done(call);
}

fn answer(call: &mpsc::UnboundedSender<ProviderEvent>, text: &str) {
    call.send(ProviderEvent::TextDelta(text.into())).unwrap();
    done(call);
}

pub(super) fn submit(harness: &LoopHarness, text: &str) {
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    });
}

fn approve(harness: &LoopHarness, tool_item_id: ItemId) {
    harness.send(Action::ToolApproval {
        tool_item_id,
        decision: miso_core::protocol::Decision::Approve { note: None },
    });
}

/// The tool items of the root's turns, in order.
fn items(session: &Session) -> Vec<miso_core::types::ToolItem> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .flat_map(|turn| turn.items().iter())
        .filter_map(|item| match &**item {
            miso_core::types::Item::Tool(tool) => Some(tool.clone()),
            _ => None,
        })
        .collect()
}

fn statuses(session: &Session) -> Vec<ToolItemStatus> {
    items(session).iter().map(|tool| tool.status()).collect()
}

fn last_answer(session: &Session) -> Option<TurnStatus> {
    session
        .turns()
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant())
        .map(|turn| turn.status())
}

fn results(session: &Session) -> Vec<ResultDeliveryState> {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().delivery),
            _ => None,
        })
        .collect()
}

/// How many times `text` reaches the model in `prompt`.
fn times(prompt: &PromptProjection, text: &str) -> usize {
    format!("{:?}", prompt.turns()).matches(text).count()
}

/// What a restart finds: the logs of `first`, as they are on disk now.
struct Restart {
    dir: Arc<tempfile::TempDir>,
    store: SessionStore,
    id: uuid::Uuid,
}

impl Restart {
    async fn of(first: &LoopHarness) -> Self {
        first.flush().await;
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let store = SessionStore::for_test_in(&dir);
        let id = first.root;
        let log = store.log_path(id);
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::copy(first.store.log_path(id), log).unwrap();
        for child in first.store.children(id).unwrap() {
            let child = child.session.id();
            let log = store.child_log_path(id, child);
            std::fs::create_dir_all(log.parent().unwrap()).unwrap();
            std::fs::copy(first.store.child_log_path(id, child), log).unwrap();
        }
        Self { dir, store, id }
    }

    fn start(&self, provider: PromptProvider, tools: Vec<Arc<dyn Tool>>) -> LoopHarness {
        self.start_with(provider, tools, RootOptions::default())
    }

    fn start_with(
        &self,
        provider: PromptProvider,
        tools: Vec<Arc<dyn Tool>>,
        options: RootOptions,
    ) -> LoopHarness {
        self.start_with_children(provider, Arc::new(inert_provider()), tools, options)
    }

    fn start_with_children<C: Provider + Send + Sync + 'static>(
        &self,
        provider: PromptProvider,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
        options: RootOptions,
    ) -> LoopHarness {
        LoopHarness::root_resumed_with_options(
            self.dir.clone(),
            self.store.clone(),
            self.id,
            provider,
            child_provider,
            tools,
            options,
        )
    }

    /// Rewrites `from` in the log of Subagent `child`, keeping its lines.
    fn edit_child_log(&self, child: uuid::Uuid, from: &str, to: &str) {
        let path = self.store.child_log_path(self.id, child);
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(log.contains(from), "{log}");
        std::fs::write(path, log.replace(from, to)).unwrap();
    }
}

fn root(provider: PromptProvider, tools: Vec<Arc<dyn Tool>>, options: RootOptions) -> LoopHarness {
    LoopHarness::root_with_options(provider, Arc::new(inert_provider()), tools, options)
}

fn one_tool_at_a_time() -> RootOptions {
    let mut options = RootOptions::default();
    options.limits.concurrent_tools = NonZeroUsize::MIN;
    options
}

/// A root that takes child events from the test, past a first answered turn.
async fn root_with_scripted_children(tools: Vec<Arc<dyn Tool>>) -> (LoopHarness, Calls) {
    let (provider, mut calls) = provider();
    let options = RootOptions {
        script_child_events: true,
        ..RootOptions::default()
    };
    let mut harness = root(provider, tools, options);
    submit(&harness, "hello");
    answer(&next_call(&mut calls).await.1, "hi");
    harness
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
    (harness, calls)
}

fn finish(harness: &LoopHarness, response: &str) {
    harness.finish_child(terminal_child(
        harness.root,
        RunOutcome::Completed {
            response: response.into(),
        },
    ));
}

#[tokio::test]
async fn an_answer_cut_off_is_asked_for_again() {
    let (first_provider, mut calls) = provider();
    let first = root(first_provider, Vec::new(), RootOptions::default());
    submit(&first, "go");
    let (_, call) = next_call(&mut calls).await;
    call.send(ProviderEvent::TextDelta("half an ans".into()))
        .unwrap();
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let mut second = restart.start(second_provider, Vec::new());
    let (prompt, call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "go"), 1);
    answer(&call, "all of it");
    second
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
}

#[tokio::test]
async fn a_read_cut_off_runs_again() {
    let read = Arc::new(HoldTool::new("read"));
    let (first_provider, mut calls) = provider();
    let first = root(first_provider, tools(&[&read]), RootOptions::default());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("read", "{}")]);
    soon(read.entered.notified()).await;
    let restart = Restart::of(&first).await;

    let read = Arc::new(HoldTool::new("read").output("the file"));
    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, tools(&[&read]));
    soon(read.entered.notified()).await;
    read.release.notify_one();

    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "the file"), 1);
}

#[tokio::test]
async fn a_shell_call_cut_off_does_not_run_again_and_the_model_is_told() {
    let shell = shell_tool();
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, tools(&[&shell]), RootOptions::default());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("shell", "{}")]);
    let waiting = first
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
        .await;
    approve(&first, items(&waiting)[0].id());
    soon(shell.entered.notified()).await;
    let restart = Restart::of(&first).await;

    let shell = shell_tool();
    let (second_provider, mut calls) = provider();
    let second = restart.start(second_provider, tools(&[&shell]));
    let (prompt, _) = next_call(&mut calls).await;

    assert_eq!(times(&prompt, "may have partially run"), 1);
    assert_eq!(statuses(&second.session()), [ToolItemStatus::Interrupted]);
    assert_eq!(shell.executions(), 0);
}

#[tokio::test]
async fn an_approval_that_was_waiting_is_asked_again() {
    let shell = shell_tool();
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, tools(&[&shell]), RootOptions::default());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("shell", "{}")]);
    first
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
        .await;
    let restart = Restart::of(&first).await;

    let shell = shell_tool();
    let (second_provider, mut calls) = provider();
    let mut second = restart.start(second_provider, tools(&[&shell]));
    let waiting = second
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
        .await;
    assert!(calls.try_recv().is_err());
    approve(&second, items(&waiting)[0].id());
    soon(shell.entered.notified()).await;
    shell.release.notify_one();
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "held"), 1);
}

#[tokio::test]
async fn an_approved_call_that_never_started_is_asked_again() {
    let shell = shell_tool();
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, tools(&[&shell]), one_tool_at_a_time());
    submit(&first, "go");
    call_tools(
        &next_call(&mut calls).await.1,
        &[("shell", "{}"), ("shell", "{}")],
    );
    let waiting = first
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval; 2])
        .await;
    for tool in items(&waiting) {
        approve(&first, tool.id());
    }
    first
        .session_until(|session| {
            statuses(session) == [ToolItemStatus::Running, ToolItemStatus::Approved]
        })
        .await;
    let restart = Restart::of(&first).await;

    let shell = shell_tool();
    let (second_provider, _calls) = provider();
    let mut second = restart.start(second_provider, tools(&[&shell]));
    second
        .session_until(|session| {
            statuses(session)
                == [
                    ToolItemStatus::Interrupted,
                    ToolItemStatus::AwaitingApproval,
                ]
        })
        .await;
}

#[tokio::test]
async fn a_call_that_is_now_unknown_or_invalid_fails_and_the_turn_goes_on() {
    let gone = Arc::new(HoldTool::new("write"));
    let changed = Arc::new(HoldTool::new("edit"));
    let read = Arc::new(HoldTool::new("read"));
    let (first_provider, mut calls) = provider();
    let mut first = root(
        first_provider,
        tools(&[&read, &gone, &changed]),
        one_tool_at_a_time(),
    );
    submit(&first, "go");
    call_tools(
        &next_call(&mut calls).await.1,
        &[("read", "{}"), ("write", "{}"), ("edit", "{}")],
    );
    soon(read.entered.notified()).await;
    first
        .session_until(|session| statuses(session).len() == 3)
        .await;
    let restart = Restart::of(&first).await;

    let read = Arc::new(HoldTool::new("read"));
    let changed = Arc::new(HoldTool::new("edit").parameters(serde_json::json!({
        "type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]
    })));
    let (second_provider, mut calls) = provider();
    let mut second = restart.start(second_provider, tools(&[&read, &changed]));
    second
        .session_until(|session| {
            statuses(session)[1..] == [ToolItemStatus::Failed, ToolItemStatus::Failed]
        })
        .await;
    read.release.notify_one();

    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "unknown or ineligible"), 1);
    assert_eq!(changed.executions(), 0);
}

#[tokio::test]
async fn a_turn_with_only_unknown_calls_goes_on() {
    let gone = Arc::new(HoldTool::new("write").approval(shell_approval()));
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, tools(&[&gone]), RootOptions::default());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("write", "{}")]);
    first
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval])
        .await;
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let second = restart.start(second_provider, Vec::new());
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "unknown or ineligible"), 1);
    assert_eq!(statuses(&second.session()), [ToolItemStatus::Failed]);
}

#[tokio::test]
async fn the_call_limit_counts_the_calls_made_before_the_restart() {
    let limited = || {
        let mut options = RootOptions::default();
        options.limits.calls_per_turn = NonZeroUsize::new(2).unwrap();
        options
    };
    let read = Arc::new(HoldTool::new("read"));
    let (first_provider, mut calls) = provider();
    let first = root(first_provider, tools(&[&read]), limited());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("read", "{}")]);
    soon(read.entered.notified()).await;
    let restart = Restart::of(&first).await;

    let read = Arc::new(HoldTool::new("read"));
    read.release.notify_one();
    let (second_provider, mut calls) = provider();
    let mut second = restart.start_with(second_provider, tools(&[&read]), limited());
    let (_, call) = next_call(&mut calls).await;
    for id in ["second", "third"] {
        call.send(ProviderEvent::ToolCallStarted {
            item_id: id.into(),
            call_id: id.into(),
            name: "read".into(),
        })
        .unwrap();
    }
    done(&call);

    let ended = second
        .session_until(|session| last_answer(session) == Some(TurnStatus::Interrupted))
        .await;
    assert_eq!(items(&ended).len(), 2);
}

#[tokio::test]
async fn a_subagent_start_that_never_ran_keeps_its_call_id() {
    let read = Arc::new(HoldTool::new("read"));
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, tools(&[&read]), one_tool_at_a_time());
    submit(&first, "go");
    call_tools(
        &next_call(&mut calls).await.1,
        &[
            ("read", "{}"),
            (
                "subagent",
                r#"{"action":"start","description":"look","prompt":"look around"}"#,
            ),
        ],
    );
    soon(read.entered.notified()).await;
    first
        .session_until(|session| statuses(session).len() == 2)
        .await;
    let restart = Restart::of(&first).await;

    let read = Arc::new(HoldTool::new("read"));
    let (second_provider, _calls) = provider();
    let mut second = restart.start(second_provider, tools(&[&read]));
    second
        .session_until(|session| statuses(session).get(1) == Some(&ToolItemStatus::Completed))
        .await;
    let child = second.child_started(1).await;
    // Read from its log: it may have ended already, and its Feed with it.
    let child = second.record(child).await;
    assert_eq!(child.delegation().unwrap().spawn_tool_call_id, "subagent-1");
}

#[tokio::test]
async fn a_result_of_a_subagent_the_restart_interrupted_reaches_the_continued_turn_once() {
    let read = Arc::new(HoldTool::new("read"));
    let (first_provider, mut calls) = provider();
    let (child_provider, mut child_calls) = provider();
    let mut first = LoopHarness::root(first_provider, Arc::new(child_provider), tools(&[&read]));
    submit(&first, "go");
    call_tools(
        &next_call(&mut calls).await.1,
        &[
            ("read", "{}"),
            (
                "subagent",
                r#"{"action":"start","description":"look","prompt":"look around"}"#,
            ),
        ],
    );
    soon(read.entered.notified()).await;
    let _child = next_call(&mut child_calls).await;
    first
        .session_until(|session| statuses(session).get(1) == Some(&ToolItemStatus::Completed))
        .await;
    let restart = Restart::of(&first).await;
    // It cannot be continued, so it settles Interrupted while main's turn goes on.
    let child = first.store.children(first.root).unwrap()[0].session.id();
    restart.edit_child_log(child, r#","mode":"code""#, "");

    let read = Arc::new(HoldTool::new("read"));
    let (second_provider, mut calls) = provider();
    let second = restart.start(second_provider, tools(&[&read]));
    soon(read.entered.notified()).await;
    assert_eq!(results(&second.session()), [ResultDeliveryState::Pending]);
    read.release.notify_one();

    let (prompt, call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "Delegated result (input data)"), 1);
    answer(&call, "done");
}

#[tokio::test]
async fn a_result_that_was_being_sent_is_sent_again_once() {
    let (first, mut calls) = root_with_scripted_children(Vec::new()).await;
    finish(&first, "the-finding");
    let (_, call) = next_call(&mut calls).await;
    call.send(ProviderEvent::TextDelta("so".into())).unwrap();
    let mut first = first;
    first
        .session_until(|session| results(session) == [ResultDeliveryState::Accepted])
        .await;
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let mut second = restart.start(second_provider, Vec::new());
    let (prompt, call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "the-finding"), 1);
    answer(&call, "noted");
    second
        .session_until(|session| results(session) == [ResultDeliveryState::Accepted])
        .await;
    submit(&second, "next");
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "the-finding"), 1);
}

#[tokio::test]
async fn a_waiting_result_steers_the_continued_turn_at_its_tool_boundary() {
    let read = Arc::new(HoldTool::new("read"));
    let (mut first, mut calls) = root_with_scripted_children(tools(&[&read])).await;
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("read", "{}")]);
    soon(read.entered.notified()).await;
    finish(&first, "the-finding");
    first
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    let restart = Restart::of(&first).await;

    let read = Arc::new(HoldTool::new("read"));
    read.release.notify_one();
    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, tools(&[&read]));
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "the-finding"), 1);
}

#[tokio::test]
async fn a_waiting_result_wakes_the_root_when_the_continued_answer_ends() {
    let read = Arc::new(HoldTool::new("read"));
    read.release.notify_one();
    let (mut first, mut calls) = root_with_scripted_children(tools(&[&read])).await;
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("read", "{}")]);
    let (_, continuation) = next_call(&mut calls).await;
    continuation
        .send(ProviderEvent::TextDelta("so".into()))
        .unwrap();
    finish(&first, "the-finding");
    first
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, Vec::new());
    let (prompt, call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "the-finding"), 0);
    answer(&call, "done");
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "the-finding"), 1);
}

#[tokio::test]
async fn an_idle_root_keeps_a_waiting_result_for_its_next_call() {
    let (mut first, mut calls) = root_with_scripted_children(Vec::new()).await;
    finish(&first, "the-finding");
    let (_, call) = next_call(&mut calls).await;
    call.send(ProviderEvent::Error(
        miso_core::provider::types::ProviderError::Parse("signed out".into()),
    ))
    .unwrap();
    first
        .session_until(|session| results(session) == [ResultDeliveryState::Pending])
        .await;
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let second = restart.start(second_provider, Vec::new());
    submit(&second, "next");
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "next"), 1);
    assert_eq!(times(&prompt, "the-finding"), 1);
}

#[tokio::test]
async fn a_stopped_root_holds_a_queued_message_until_a_new_one() {
    let write = Arc::new(HoldTool::new("write"));
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, tools(&[&write]), RootOptions::default());
    submit(&first, "go");
    call_tools(&next_call(&mut calls).await.1, &[("write", "{}")]);
    soon(write.entered.notified()).await;
    submit(&first, "queued-earlier");
    first.session_until(Session::has_ready_user_turn).await;
    first.send(first.cancel_action());
    // The tool holds on, so the Cancel is still ending it.
    soon(write.signalled.notified()).await;
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let mut second = restart.start(second_provider, Vec::new());
    assert_eq!(second.session().continuation(), Continuation::Stopped);
    submit(&second, "typed-later");

    let (prompt, call) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "queued-earlier"), 1);
    assert_eq!(times(&prompt, "typed-later"), 1);
    answer(&call, "ok");
    second
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
}

fn write_tool() -> Arc<HoldTool> {
    // Offered outside Plan Mode only, as the file-changing tools are.
    Arc::new(
        HoldTool::new("write")
            .approval(shell_approval())
            .eligibility(miso_core::tool::ToolEligibility::NonPlanModes),
    )
}

async fn enter_plan_mode(harness: &mut LoopHarness) {
    harness.send(Action::SetMode("plan".into()));
    harness
        .session_until(|session| session.live().mode() == "plan")
        .await;
}

fn offers_write(prompt: &PromptProjection) -> bool {
    prompt.tool_names().iter().any(|name| name == "write")
}

/// A root cut off mid-answer in Plan Mode, under a Code default.
async fn cut_off_in_plan_mode() -> Restart {
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, vec![write_tool()], RootOptions::default());
    enter_plan_mode(&mut first).await;
    submit(&first, "go");
    let (prompt, call) = next_call(&mut calls).await;
    assert!(!offers_write(&prompt));
    call.send(ProviderEvent::TextDelta("half".into())).unwrap();
    Restart::of(&first).await
}

/// A field that changes nothing, to put where the log holds the Mode.
const NO_MODE: &str = r#""Continuation":{"Allowed":{"cut_offs":0}}"#;

/// Rewrites the Mode the log of `restart` holds, keeping its lines.
fn replace_logged_mode(restart: &Restart, field: &str) {
    let path = restart.store.log_path(restart.id);
    let log = std::fs::read_to_string(&path).unwrap();
    let logged = r#""Mode":"plan""#;
    assert!(log.contains(logged), "{log}");
    // An earlier turn's Mode would otherwise stand in for the one replaced.
    let log = log.replace(r#""Mode":"code""#, field);
    std::fs::write(path, log.replace(logged, field)).unwrap();
}

#[tokio::test]
async fn work_cut_off_in_plan_mode_cannot_write_after_a_restart() {
    let restart = cut_off_in_plan_mode().await;

    let held = write_tool();
    let (second_provider, mut calls) = provider();
    let second = restart.start(second_provider, vec![held.clone()]);
    let (prompt, call) = next_call(&mut calls).await;
    assert!(!offers_write(&prompt));
    call_tools(&call, &[("write", "{}")]);
    next_call(&mut calls).await;

    assert_eq!(second.session().live().mode(), "plan");
    assert_eq!(statuses(&second.session()), [ToolItemStatus::Failed]);
    assert_eq!(held.executions(), 0);
}

#[tokio::test]
async fn a_switch_to_plan_mode_during_a_shell_call_survives_the_cut_off() {
    let shell = shell_tool();
    let (first_provider, mut calls) = provider();
    let mut offered = tools(&[&shell]);
    offered.push(write_tool());
    let mut first = root(first_provider, offered, RootOptions::default());
    submit(&first, "go");
    call_tools(
        &next_call(&mut calls).await.1,
        &[("shell", "{}"), ("write", "{}")],
    );
    let waiting = first
        .session_until(|session| statuses(session) == [ToolItemStatus::AwaitingApproval; 2])
        .await;
    approve(&first, items(&waiting)[0].id());
    soon(shell.entered.notified()).await;
    enter_plan_mode(&mut first).await;
    let restart = Restart::of(&first).await;

    let held = write_tool();
    let (second_provider, mut calls) = provider();
    let second = restart.start(second_provider, vec![held.clone()]);
    let (prompt, _) = next_call(&mut calls).await;

    assert!(!offers_write(&prompt));
    assert_eq!(
        statuses(&second.session()),
        [ToolItemStatus::Interrupted, ToolItemStatus::Failed]
    );
    assert_eq!(held.executions(), 0);
}

#[tokio::test]
async fn a_message_queued_behind_a_command_in_plan_mode_is_sent_in_plan_mode() {
    let shell = Arc::new(HoldTool::new("shell"));
    let (first_provider, _calls) = provider();
    let mut first = root(first_provider, tools(&[&shell]), RootOptions::default());
    enter_plan_mode(&mut first).await;
    first.send(Action::SubmitShell {
        submission_id: uuid::Uuid::new_v4(),
        command: "sleep".into(),
    });
    soon(shell.entered.notified()).await;
    submit(&first, "go");
    first.session_until(Session::has_ready_user_turn).await;
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, vec![write_tool()]);
    let (prompt, _) = next_call(&mut calls).await;

    assert_eq!(times(&prompt, "go"), 1);
    assert!(!offers_write(&prompt));
}

#[tokio::test]
async fn an_idle_resume_uses_the_saved_default_mode() {
    let (first_provider, mut calls) = provider();
    let mut first = root(first_provider, Vec::new(), RootOptions::default());
    submit(&first, "go");
    answer(&next_call(&mut calls).await.1, "done");
    first
        .session_until(|session| last_answer(session) == Some(TurnStatus::Finalized))
        .await;
    enter_plan_mode(&mut first).await;
    let restart = Restart::of(&first).await;

    let (second_provider, mut calls) = provider();
    let second = restart.start(second_provider, vec![write_tool()]);
    submit(&second, "next");
    let (prompt, _) = next_call(&mut calls).await;

    assert!(offers_write(&prompt));
}

#[tokio::test]
async fn work_whose_mode_is_gone_or_unknown_ends_interrupted_and_stays_ended() {
    // A Mode that was removed, and a log that holds none, as v0.1.0 wrote it.
    for (logged, reported) in [(r#""Mode":"review""#, "review"), (NO_MODE, "older Miso")] {
        let restart = cut_off_in_plan_mode().await;
        replace_logged_mode(&restart, logged);

        let (second_provider, mut calls) = provider();
        let mut second = restart.start(second_provider, Vec::new());
        let opened = second
            .session_until(|session| session.live().mode() == "code")
            .await;
        assert!(matches!(
            last_answer(&opened),
            Some(TurnStatus::Interrupted)
        ));
        assert_eq!(opened.continuation(), Continuation::Stopped);
        let error = opened.live().error().expect("an error is shown");
        assert!(error.to_string().contains(reported), "{error}");
        assert!(calls.try_recv().is_err());

        let again = Restart::of(&second).await;
        let (third_provider, mut calls) = provider();
        let third = again.start(third_provider, Vec::new());
        submit(&third, "next");
        // The first call the loop makes is for the new message, so nothing was sent again
        // before it.
        let (prompt, _) = next_call(&mut calls).await;
        assert_eq!(times(&prompt, "next"), 1);
        assert!(third.session().live().error().is_none());
    }
}

#[tokio::test]
async fn a_result_being_sent_in_plan_mode_is_sent_again_only_in_that_mode() {
    let (mut first, mut calls) = root_with_scripted_children(vec![write_tool()]).await;
    enter_plan_mode(&mut first).await;
    finish(&first, "the-finding");
    let (prompt, call) = next_call(&mut calls).await;
    assert!(!offers_write(&prompt));
    call.send(ProviderEvent::TextDelta("so".into())).unwrap();
    first
        .session_until(|session| results(session) == [ResultDeliveryState::Accepted])
        .await;

    let restart = Restart::of(&first).await;
    let (second_provider, mut calls) = provider();
    let _second = restart.start(second_provider, vec![write_tool()]);
    let (prompt, _) = next_call(&mut calls).await;
    assert_eq!(times(&prompt, "the-finding"), 1);
    assert!(!offers_write(&prompt));

    let restart = Restart::of(&first).await;
    replace_logged_mode(&restart, NO_MODE);
    let (third_provider, mut calls) = provider();
    let mut third = restart.start(third_provider, vec![write_tool()]);
    third
        .session_until(|session| session.continuation() == Continuation::Stopped)
        .await;
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn a_mode_change_on_an_empty_session_makes_no_log() {
    let (first_provider, _calls) = provider();
    let mut first = root(first_provider, Vec::new(), RootOptions::default());
    enter_plan_mode(&mut first).await;
    first.flush().await;

    assert!(!first.store.log_path(first.root).exists());
}

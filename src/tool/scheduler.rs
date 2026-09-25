use super::context::{GateMessage, GateRequest, ToolContext, ToolProgress};
use crate::agent::shell::{ShellErrorCode, ShellInput, ShellOutputChunk, ShellResult};
use crate::agent::tools::shell::{
    ShellOutputSink, execute_shell_with_cancellation_and_output, shell_output_state,
};
use crate::agent::types::ItemId;
use crate::tool::{
    ResolvedPath, Tool, ToolArguments, ToolEffect, ToolError, ToolFailure, ToolStatus,
    edit_file_with_cancellation, read_file_with_metadata, write_file_with_cancellation,
};
use futures::FutureExt;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::num::NonZeroUsize;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub(crate) use super::context::ToolCancellation;
pub(crate) use super::protocol::ToolOutput;
pub(crate) type ToolResult = Result<ToolOutput, ToolFailure>;
type ShellFuture = Pin<Box<dyn Future<Output = ShellResult> + Send>>;
type FailureHandler = fn(ToolError, bool) -> CompletionOutcome;

pub(crate) struct ToolInvocation {
    sequence: usize,
    item_id: ItemId,
    effect: ToolEffect,
    mutation_key: Option<PathBuf>,
    cancellation: ToolCancellation,
    run: InvocationRun,
}

// The existing constructors remain for Agent consumers until the T7 cutover.
// All variants now reach the same gate, admission queues, and task set.
enum InvocationRun {
    File(Box<dyn FnOnce(&ToolCancellation) -> ToolResult + Send>),
    Shell(Box<dyn FnOnce(CancellationToken, ShellOutputSink) -> ShellFuture + Send>),
    Registered(Arc<dyn Tool>, Value),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CompletionOutcome {
    File(ToolResult),
    Shell(ShellResult),
    Tool(super::protocol::ToolResult),
}

impl ToolInvocation {
    pub(crate) fn new(
        sequence: usize,
        item_id: ItemId,
        arguments: ToolArguments,
        path: ResolvedPath,
        edit_source_bytes: usize,
        edit_result_bytes: usize,
    ) -> Self {
        let effect = match arguments {
            ToolArguments::Read(_) => ToolEffect::Read,
            _ => ToolEffect::Mutation,
        };
        Self {
            sequence,
            item_id,
            effect,
            mutation_key: (effect == ToolEffect::Mutation)
                .then(|| path.mutation_key().to_path_buf()),
            cancellation: ToolCancellation::new(),
            run: InvocationRun::File(Box::new(move |cancellation| match arguments {
                ToolArguments::Read(arguments) => read_file_with_metadata(&arguments, &path),
                ToolArguments::Write(arguments) => {
                    write_file_with_cancellation(&arguments, &path, cancellation).map(Into::into)
                }
                ToolArguments::Edit(arguments) => edit_file_with_cancellation(
                    &arguments,
                    &path,
                    cancellation,
                    edit_source_bytes,
                    edit_result_bytes,
                )
                .map(Into::into),
            })),
        }
    }

    pub(crate) fn shell(
        sequence: usize,
        item_id: ItemId,
        input: ShellInput,
        workspace_root: PathBuf,
        shell: PathBuf,
    ) -> Self {
        Self {
            sequence,
            item_id,
            effect: ToolEffect::Read,
            mutation_key: None,
            cancellation: ToolCancellation::new(),
            run: InvocationRun::Shell(Box::new(move |cancellation, output| {
                Box::pin(async move {
                    execute_shell_with_cancellation_and_output(
                        &input,
                        &workspace_root,
                        &shell,
                        cancellation,
                        Some(output),
                    )
                    .await
                })
            })),
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Agent registry assembly is connected in miso-yza.7"
        )
    )]
    pub(crate) fn registered(
        sequence: usize,
        item_id: ItemId,
        tool: Arc<dyn Tool>,
        arguments: Value,
    ) -> Self {
        Self {
            sequence,
            item_id,
            effect: ToolEffect::Read,
            mutation_key: None,
            cancellation: ToolCancellation::new(),
            run: InvocationRun::Registered(tool, arguments),
        }
    }

    pub(crate) fn item_id(&self) -> ItemId {
        self.item_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchedulerWork {
    ProviderTool,
    UserMaterialization,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SchedulerEvent {
    Prepared {
        sequence: usize,
        item_id: ItemId,
        request: GateRequest,
        work: SchedulerWork,
    },
    Started {
        sequence: usize,
        item_id: ItemId,
        work: SchedulerWork,
    },
    Output {
        item_id: ItemId,
        chunks: Vec<ShellOutputChunk>,
    },
    Progress {
        item_id: ItemId,
        progress: ToolProgress,
    },
    Finished {
        sequence: usize,
        item_id: ItemId,
        result: ToolResult,
        work: SchedulerWork,
        outcome: CompletionOutcome,
    },
}

impl SchedulerEvent {
    pub(crate) fn is_user_materialization(&self) -> bool {
        matches!(
            self,
            Self::Prepared {
                work: SchedulerWork::UserMaterialization,
                ..
            } | Self::Started {
                work: SchedulerWork::UserMaterialization,
                ..
            } | Self::Finished {
                work: SchedulerWork::UserMaterialization,
                ..
            }
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Preparing,
    AwaitingApproval,
    Ready,
    Starting,
    Running,
    Cancelled,
}

struct InvocationState {
    sequence: usize,
    work: SchedulerWork,
    stage: Stage,
    cancellation: ToolCancellation,
    gate: Option<GateMessage>,
    resource: Option<PathBuf>,
    admitted: Arc<AtomicBool>,
    task_id: tokio::task::Id,
    failure: FailureHandler,
    report_gate: bool,
}

struct Completion {
    item_id: ItemId,
    outcome: CompletionOutcome,
}

enum Signal {
    Gate(ItemId, GateMessage),
    Output(ItemId, Vec<ShellOutputChunk>),
    Progress(ItemId, ToolProgress),
}

pub(crate) struct Scheduler {
    invocations: HashMap<ItemId, InvocationState>,
    ready: VecDeque<ItemId>,
    tasks: JoinSet<Completion>,
    events: VecDeque<SchedulerEvent>,
    signal_tx: mpsc::Sender<Signal>,
    signals: mpsc::Receiver<Signal>,
    cancelled: bool,
    max_concurrency: usize,
}

impl Scheduler {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_max_concurrency(NonZeroUsize::MAX)
    }

    pub(crate) fn with_max_concurrency(max_concurrency: NonZeroUsize) -> Self {
        let (signal_tx, signals) = mpsc::channel(32);
        Self {
            invocations: HashMap::new(),
            ready: VecDeque::new(),
            tasks: JoinSet::new(),
            events: VecDeque::new(),
            signal_tx,
            signals,
            cancelled: false,
            max_concurrency: max_concurrency.get(),
        }
    }

    pub(crate) fn admit(&mut self, invocation: ToolInvocation) {
        self.admit_with_work(invocation, SchedulerWork::ProviderTool);
    }

    pub(crate) fn admit_user_materialization(
        &mut self,
        invocation: ToolInvocation,
    ) -> Result<(), ToolInvocation> {
        if invocation.effect != ToolEffect::Read
            || matches!(invocation.run, InvocationRun::Shell(_))
        {
            return Err(invocation);
        }
        self.admit_with_work(invocation, SchedulerWork::UserMaterialization);
        Ok(())
    }

    fn admit_with_work(&mut self, invocation: ToolInvocation, work: SchedulerWork) {
        let item_id = invocation.item_id;
        if self.invocations.contains_key(&item_id) {
            return;
        }
        let report_gate = matches!(invocation.run, InvocationRun::Registered(..));
        let failure = match &invocation.run {
            InvocationRun::File(_) => file_failure as FailureHandler,
            InvocationRun::Shell(_) => shell_failure as FailureHandler,
            InvocationRun::Registered(..) => shared_failure as FailureHandler,
        };
        let admitted = Arc::new(AtomicBool::new(false));
        let cancellation = invocation.cancellation.clone();
        if self.cancelled {
            cancellation.cancel();
        }
        let sequence = invocation.sequence;
        let task_id = self
            .tasks
            .spawn(run_invocation(
                invocation,
                self.signal_tx.clone(),
                Arc::clone(&admitted),
                failure,
            ))
            .id();
        self.invocations.insert(
            item_id,
            InvocationState {
                sequence,
                work,
                stage: if self.cancelled {
                    Stage::Cancelled
                } else {
                    Stage::Preparing
                },
                cancellation,
                gate: None,
                resource: None,
                admitted,
                task_id,
                failure,
                report_gate,
            },
        );
    }

    /// Called only after the Agent has durably decided the batch and received its start command.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "Agent batch release is connected in miso-yza.8")
    )]
    pub(crate) fn release_approval(&mut self, item_id: ItemId, approved: bool) -> bool {
        let Some(state) = self.invocations.get_mut(&item_id) else {
            return false;
        };
        if state.stage != Stage::AwaitingApproval {
            return false;
        }
        if approved {
            state.stage = Stage::Ready;
            self.ready.push_back(item_id);
        } else {
            state.stage = Stage::Cancelled;
            if let Some(gate) = state.gate.take() {
                let _ = gate
                    .decision
                    .send(Err(ToolError::denied("tool execution denied")));
            }
        }
        self.start_ready();
        true
    }

    pub(crate) fn cancel(&mut self) {
        if self.is_idle() {
            return;
        }
        self.cancelled = true;
        self.cancel_work(None);
    }

    pub(crate) fn cancel_provider_tools(&mut self) {
        self.cancel_work(Some(SchedulerWork::ProviderTool));
        self.start_ready();
    }

    fn cancel_work(&mut self, selected: Option<SchedulerWork>) {
        for (id, state) in &mut self.invocations {
            if selected.is_some_and(|work| state.work != work) {
                continue;
            }
            state.cancellation.cancel();
            if state.stage != Stage::Running {
                state.stage = Stage::Cancelled;
                state.gate.take();
                self.ready.retain(|queued| queued != id);
                self.events.retain(|event| !matches!(event, SchedulerEvent::Started { item_id, .. } | SchedulerEvent::Prepared { item_id, .. } if item_id == id));
            }
        }
    }

    pub(crate) fn has_provider_work(&self) -> bool {
        self.invocations
            .values()
            .any(|state| state.work == SchedulerWork::ProviderTool)
            || self
                .events
                .iter()
                .any(|event| !event.is_user_materialization())
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.invocations.is_empty() && self.tasks.is_empty() && self.events.is_empty()
    }

    pub(crate) async fn next_event(&mut self) -> Option<SchedulerEvent> {
        loop {
            if let Some(event) = self.events.pop_front() {
                if self.is_idle() {
                    self.cancelled = false;
                }
                return Some(event);
            }
            // Reap completions even when a running tool continuously reports progress.
            if let Some(completed) = self.tasks.try_join_next_with_id() {
                self.settle(completed);
                continue;
            }
            for _ in 0..32 {
                let Ok(signal) = self.signals.try_recv() else {
                    break;
                };
                self.receive_signal(signal);
            }
            self.start_ready();
            if !self.events.is_empty() {
                continue;
            }
            if self.tasks.is_empty() {
                return None;
            }
            tokio::select! {
                biased;
                signal = self.signals.recv() => if let Some(signal) = signal { self.receive_signal(signal); },
                completed = self.tasks.join_next_with_id() => {
                    let Some(completed) = completed else { continue; };
                    self.settle(completed);
                }
            }
        }
    }

    fn settle(&mut self, completed: Result<(tokio::task::Id, Completion), tokio::task::JoinError>) {
        let completion = match completed {
            Ok((_, completion)) => completion,
            Err(error) => {
                let Some((item_id, state)) = self
                    .invocations
                    .iter()
                    .find(|(_, state)| state.task_id == error.id())
                else {
                    return;
                };
                Completion {
                    item_id: *item_id,
                    outcome: (state.failure)(
                        ToolError::failure("io", "tool task failed before completion"),
                        state.admitted.load(Ordering::Acquire),
                    ),
                }
            }
        };
        let Some(state) = self.invocations.remove(&completion.item_id) else {
            return;
        };
        self.ready.retain(|id| *id != completion.item_id);
        let mut outcome = completion.outcome;
        if !state.admitted.load(Ordering::Acquire)
            && matches!(&outcome, CompletionOutcome::Tool(result) if result.status == ToolStatus::Completed)
        {
            outcome = shared_failure(
                ToolError::failure(
                    "protocol_error",
                    "tool completed without execution permission",
                ),
                false,
            );
        }
        self.events.push_back(SchedulerEvent::Finished {
            sequence: state.sequence,
            item_id: completion.item_id,
            result: legacy_result(&outcome),
            work: state.work,
            outcome,
        });
    }

    fn receive_signal(&mut self, signal: Signal) {
        match signal {
            Signal::Gate(item_id, gate) => {
                let Some(state) = self.invocations.get_mut(&item_id) else {
                    return;
                };
                if state.stage != Stage::Preparing {
                    return;
                }
                state.resource = gate.request.exclusive_resource.clone();
                state.stage = if gate.request.approval.is_some() {
                    Stage::AwaitingApproval
                } else {
                    Stage::Ready
                };
                if state.report_gate {
                    self.events.push_back(SchedulerEvent::Prepared {
                        sequence: state.sequence,
                        item_id,
                        request: gate.request.clone(),
                        work: state.work,
                    });
                }
                state.gate = Some(gate);
                if state.stage == Stage::Ready {
                    self.ready.push_back(item_id);
                }
            }
            Signal::Output(item_id, chunks) => {
                if self.invocations.contains_key(&item_id) {
                    self.events
                        .push_back(SchedulerEvent::Output { item_id, chunks });
                }
            }
            Signal::Progress(item_id, progress) => {
                if self.invocations.contains_key(&item_id) {
                    self.events
                        .push_back(SchedulerEvent::Progress { item_id, progress });
                }
            }
        }
    }

    fn start_ready(&mut self) {
        if self.cancelled {
            return;
        }
        while self
            .invocations
            .values()
            .filter(|s| matches!(s.stage, Stage::Starting | Stage::Running))
            .count()
            < self.max_concurrency
        {
            let available = |id: &ItemId| {
                self.invocations.get(id).is_some_and(|candidate| {
                    candidate.stage == Stage::Ready
                        && !candidate.resource.as_ref().is_some_and(|key| {
                            self.invocations.values().any(|state| {
                                matches!(state.stage, Stage::Starting | Stage::Running)
                                    && state.resource.as_ref() == Some(key)
                            })
                        })
                })
            };
            let next = self
                .ready
                .iter()
                .position(|id| {
                    available(id) && self.invocations[id].work == SchedulerWork::UserMaterialization
                })
                .or_else(|| self.ready.iter().position(available));
            let Some(item_id) = next.and_then(|index| self.ready.remove(index)) else {
                break;
            };
            if let Some(state) = self.invocations.get_mut(&item_id) {
                state.stage = Stage::Starting;
                self.events.push_back(SchedulerEvent::Started {
                    sequence: state.sequence,
                    item_id,
                    work: state.work,
                });
            }
        }
    }

    pub(crate) fn acknowledge_started(&mut self, item_id: ItemId) -> bool {
        let Some(state) = self.invocations.get_mut(&item_id) else {
            return self.cancelled;
        };
        if state.stage != Stage::Starting {
            return self.cancelled || state.stage == Stage::Cancelled;
        }
        let Some(gate) = state.gate.take() else {
            return false;
        };
        state.admitted.store(true, Ordering::Release);
        state.stage = Stage::Running;
        gate.decision.send(Ok(())).is_ok()
    }
}

async fn run_invocation(
    invocation: ToolInvocation,
    signals: mpsc::Sender<Signal>,
    admitted: Arc<AtomicBool>,
    failure: FailureHandler,
) -> Completion {
    let item_id = invocation.item_id;
    let (mut context, mut runtime) = ToolContext::channel(item_id);
    context.cancellation = invocation.cancellation.clone();
    runtime.cancellation = invocation.cancellation.clone();
    let cancellation = invocation.cancellation.token();
    let run = execute_invocation(invocation, context, signals.clone(), Arc::clone(&admitted));
    let future = AssertUnwindSafe(run).catch_unwind();
    tokio::pin!(future);
    let mut requests_open = true;
    let mut progress_open = true;
    let mut cancellation_seen = false;
    let outcome = loop {
        tokio::select! {
            biased;
            _ = cancellation.cancelled(), if !cancellation_seen => {
                cancellation_seen = true;
                if !admitted.load(Ordering::Acquire) { break failure(ToolError::cancelled(), false); }
            }
            outcome = &mut future => break outcome.unwrap_or_else(|_| failure(ToolError::failure("io", "tool implementation panicked"), admitted.load(Ordering::Acquire))),
            gate = runtime.requests.recv(), if requests_open => match gate {
                Some(gate) => { if signals.send(Signal::Gate(item_id, gate)).await.is_err() { break failure(ToolError::cancelled(), false); } },
                None => requests_open = false,
            },
            progress = runtime.progress.recv(), if progress_open => match progress {
                Some(progress) => { let _ = signals.try_send(Signal::Progress(item_id, progress)); },
                None => progress_open = false,
            }
        }
    };
    Completion { item_id, outcome }
}

async fn execute_invocation(
    invocation: ToolInvocation,
    mut context: ToolContext,
    signals: mpsc::Sender<Signal>,
    admitted: Arc<AtomicBool>,
) -> CompletionOutcome {
    match invocation.run {
        InvocationRun::Registered(tool, arguments) => {
            CompletionOutcome::Tool(super::protocol::ToolResult::from_execution(
                tool.execute(arguments, context).await,
                admitted.load(Ordering::Acquire),
            ))
        }
        InvocationRun::File(run) => {
            let mut request = GateRequest::new(serde_json::json!({}));
            request.exclusive_resource = invocation.mutation_key;
            if let Err(error) = context.permission(request).await {
                return file_failure(error, false);
            }
            let cancellation = invocation.cancellation;
            CompletionOutcome::File(
                tokio::task::spawn_blocking(move || {
                    cancellation.check()?;
                    run(&cancellation).and_then(|output| cancellation.check().map(|_| output))
                })
                .await
                .unwrap_or(Err(ToolFailure::Io)),
            )
        }
        InvocationRun::Shell(run) => {
            if let Err(error) = context
                .permission(GateRequest::new(serde_json::json!({})))
                .await
            {
                return shell_failure(error, false);
            }
            let notify = Arc::new(Notify::new());
            let (output, monitor) = shell_output_state(Arc::clone(&notify));
            let future = run(invocation.cancellation.token(), output);
            tokio::pin!(future);
            loop {
                tokio::select! {
                    result = &mut future => return CompletionOutcome::Shell(result),
                    _ = notify.notified() => if let Some(chunks) = monitor.take_update() { let _ = signals.try_send(Signal::Output(invocation.item_id, chunks)); }
                }
            }
        }
    }
}

fn file_failure(error: ToolError, _: bool) -> CompletionOutcome {
    CompletionOutcome::File(Err(if matches!(error, ToolError::Cancelled { .. }) {
        ToolFailure::Cancelled
    } else {
        ToolFailure::Io
    }))
}
fn shell_failure(error: ToolError, _: bool) -> CompletionOutcome {
    CompletionOutcome::Shell(match error {
        ToolError::Cancelled { .. } => ShellResult::interrupted("", ""),
        ToolError::Denied { message } => ShellResult::denied(message),
        ToolError::Failure { message, .. } => ShellResult::error(ShellErrorCode::IoFailed, message),
    })
}
fn shared_failure(error: ToolError, started: bool) -> CompletionOutcome {
    CompletionOutcome::Tool(super::protocol::ToolResult::from_execution(
        Err(error),
        started,
    ))
}

fn legacy_result(outcome: &CompletionOutcome) -> ToolResult {
    match outcome {
        CompletionOutcome::File(result) => result.clone(),
        CompletionOutcome::Shell(result) => serde_json::to_string(result)
            .map(Into::into)
            .map_err(|_| ToolFailure::Io),
        CompletionOutcome::Tool(result) => match result.status {
            ToolStatus::Completed => result.output.clone().ok_or(ToolFailure::Io),
            ToolStatus::Cancelled | ToolStatus::Interrupted => Err(ToolFailure::Cancelled),
            _ => Err(ToolFailure::Io),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;
    use std::sync::mpsc;
    use uuid::Uuid;

    #[tokio::test]
    async fn ready_mutation_does_not_wait_for_a_running_read() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        let (release, wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            wait.recv().unwrap();
            Ok("read".into())
        }));
        let write = invocation(
            1,
            ToolEffect::Mutation,
            Some("other"),
            || Ok("write".into()),
        );
        let write_id = write.item_id();
        scheduler.admit(write);
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        let next = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            scheduler.next_event(),
        )
        .await;
        release.send(()).unwrap();
        assert!(matches!(
            next,
            Ok(Some(SchedulerEvent::Started { sequence: 1, .. }))
        ));
        scheduler.acknowledge_started(write_id);
        while next_scheduler_event(&mut scheduler).await.is_some() {}
    }

    fn invocation(
        sequence: usize,
        effect: ToolEffect,
        mutation_key: Option<&str>,
        run: impl FnOnce() -> Result<String, ToolFailure> + Send + 'static,
    ) -> ToolInvocation {
        ToolInvocation {
            sequence,
            item_id: Uuid::new_v4(),
            effect,
            mutation_key: mutation_key.map(PathBuf::from),
            cancellation: ToolCancellation::new(),
            run: InvocationRun::File(Box::new(move |_| run().map(Into::into))),
        }
    }

    async fn next_scheduler_event(scheduler: &mut Scheduler) -> Option<SchedulerEvent> {
        let event = scheduler.next_event().await;
        if let Some(SchedulerEvent::Started { item_id, .. }) = &event {
            assert!(scheduler.acknowledge_started(*item_id));
            tokio::task::yield_now().await;
        }
        event
    }

    #[tokio::test]
    async fn provider_cancellation_preserves_user_work_and_discards_unstarted_provider_work() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        scheduler.admit(invocation(0, ToolEffect::Read, None, || {
            panic!("must not run")
        }));
        scheduler.admit(invocation(1, ToolEffect::Read, None, || {
            panic!("must not run")
        }));
        scheduler.admit(invocation(2, ToolEffect::Mutation, Some("file"), || {
            panic!("must not run")
        }));
        assert!(
            scheduler
                .admit_user_materialization(invocation(3, ToolEffect::Read, None, || Ok(
                    "user".into()
                )))
                .is_ok()
        );
        scheduler.cancel_provider_tools();
        scheduler.cancel_provider_tools();
        assert!(scheduler.has_provider_work());
        let mut cancelled = Vec::new();
        let mut user_finished = false;
        while let Some(event) = next_scheduler_event(&mut scheduler).await {
            match event {
                SchedulerEvent::Finished {
                    sequence,
                    result: Err(ToolFailure::Cancelled),
                    work: SchedulerWork::ProviderTool,
                    ..
                } => cancelled.push(sequence),
                SchedulerEvent::Started {
                    work: SchedulerWork::UserMaterialization,
                    ..
                } => {}
                SchedulerEvent::Finished {
                    result: Ok(_),
                    work: SchedulerWork::UserMaterialization,
                    ..
                } => user_finished = true,
                other => panic!("unexpected event: {other:?}"),
            }
        }
        cancelled.sort_unstable();
        assert_eq!(cancelled, [0, 1, 2]);
        assert!(user_finished);
        assert!(!scheduler.has_provider_work());
        scheduler.admit(invocation(4, ToolEffect::Read, None, || {
            Ok("new provider".into())
        }));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 4, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { result: Ok(_), .. })
        ));
    }

    #[tokio::test]
    async fn provider_cancellation_preserves_running_user_reads_and_their_pending_events() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        let (release, wait) = mpsc::channel();
        assert!(
            scheduler
                .admit_user_materialization(invocation(0, ToolEffect::Read, None, move || {
                    wait.recv().unwrap();
                    Ok("running user".into())
                }))
                .is_ok()
        );
        assert!(
            scheduler
                .admit_user_materialization(invocation(1, ToolEffect::Read, None, || Ok(
                    "starting user".into()
                )))
                .is_ok()
        );
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        scheduler.admit(invocation(2, ToolEffect::Read, None, || {
            panic!("cancelled provider")
        }));
        scheduler.cancel_provider_tools();
        assert!(!scheduler.cancelled);
        release.send(()).unwrap();
        let mut finished = Vec::new();
        while let Some(event) = next_scheduler_event(&mut scheduler).await {
            if let SchedulerEvent::Finished {
                sequence, result, ..
            } = event
            {
                assert_eq!(result.is_ok(), sequence != 2);
                finished.push(sequence);
            }
        }
        finished.sort_unstable();
        assert_eq!(finished, [0, 1, 2]);
        assert!(!scheduler.has_provider_work());
    }

    #[tokio::test]
    async fn provider_cancellation_drains_running_tools_and_keeps_committing_results() {
        for committing in [false, true] {
            let mut scheduler = Scheduler::new();
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            let mut provider = invocation(0, ToolEffect::Mutation, Some("file"), || unreachable!());
            provider.run = InvocationRun::File(Box::new(move |cancellation| {
                if committing {
                    cancellation.begin_commit()?;
                }
                entered_tx.send(()).unwrap();
                wait.recv().unwrap();
                Ok("actual mutation result".into())
            }));
            scheduler.admit(provider);
            assert!(matches!(
                next_scheduler_event(&mut scheduler).await,
                Some(SchedulerEvent::Started { sequence: 0, .. })
            ));
            entered_rx.recv().unwrap();
            assert!(
                scheduler
                    .admit_user_materialization(invocation(1, ToolEffect::Read, None, || Ok(
                        "user".into()
                    )))
                    .is_ok()
            );
            scheduler.cancel_provider_tools();
            release.send(()).unwrap();
            let mut finished = Vec::new();
            while let Some(event) = next_scheduler_event(&mut scheduler).await {
                if let SchedulerEvent::Finished {
                    sequence, result, ..
                } = event
                {
                    if sequence == 0 {
                        assert_eq!(
                            result,
                            if committing {
                                Ok("actual mutation result".into())
                            } else {
                                Err(ToolFailure::Cancelled)
                            }
                        );
                    } else {
                        assert_eq!(result, Ok("user".into()));
                    }
                    finished.push(sequence);
                }
            }
            finished.sort_unstable();
            assert_eq!(finished, [0, 1]);
            assert!(!scheduler.has_provider_work());
        }
    }

    #[test]
    fn scheduler_starts_with_no_pending_events() {
        let scheduler = Scheduler::new();

        assert!(scheduler.is_idle());
    }

    #[test]
    fn mutation_commit_section_ignores_late_cancellation() {
        let cancellation = ToolCancellation::new();
        cancellation.begin_commit().unwrap();
        cancellation.cancel();

        assert_eq!(cancellation.check(), Ok(()));
    }

    #[tokio::test]
    async fn lifecycle_events_retain_the_admitted_tool_item_id() {
        let mut scheduler = Scheduler::new();
        let invocation = invocation(3, ToolEffect::Read, None, || Ok("done".to_string()));
        let item_id = invocation.item_id;
        scheduler.admit(invocation);

        assert!(
            matches!(next_scheduler_event(&mut scheduler).await, Some(SchedulerEvent::Started { item_id: event_item_id, .. }) if event_item_id == item_id)
        );
        assert!(
            matches!(next_scheduler_event(&mut scheduler).await, Some(SchedulerEvent::Finished { item_id: event_item_id, .. }) if event_item_id == item_id)
        );
    }

    #[tokio::test]
    async fn join_error_settles_exact_running_item_and_releases_capacity() {
        let mut scheduler = Scheduler::new();
        let invocation = shell_invocation(3, |_cancellation| {
            Box::pin(std::future::pending::<ShellResult>())
        });
        let item_id = invocation.item_id;
        scheduler.admit(invocation);
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                item_id: event_item_id,
                ..
            }) if event_item_id == item_id
        ));
        scheduler.tasks.abort_all();

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                item_id: event_item_id,
                outcome: CompletionOutcome::Shell(ShellResult::Error {
                    code: ShellErrorCode::IoFailed,
                    ..
                }),
                ..
            }) if event_item_id == item_id
        ));
        assert!(scheduler.is_idle());
    }

    #[tokio::test]
    async fn scheduler_waits_for_started_acknowledgement_before_execution() {
        let mut scheduler = Scheduler::new();
        let (executed_tx, executed_rx) = mpsc::channel();
        let invocation = invocation(3, ToolEffect::Read, None, move || {
            executed_tx.send(()).unwrap();
            Ok("done".to_string())
        });
        let item_id = invocation.item_id;
        scheduler.admit(invocation);

        assert!(matches!(
            scheduler.next_event().await,
            Some(SchedulerEvent::Started { item_id: event_item_id, .. }) if event_item_id == item_id
        ));
        assert!(matches!(
            executed_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        scheduler.acknowledge_started(item_id);
        tokio::task::yield_now().await;

        executed_rx.recv().unwrap();
    }

    #[tokio::test]
    async fn cancellation_settles_queued_and_active_work_once() {
        let mut scheduler = Scheduler::new();
        let (read_release, read_wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            read_wait.recv().unwrap();
            Ok("read".to_string())
        }));
        scheduler.admit(invocation(
            1,
            ToolEffect::Mutation,
            Some("file.txt"),
            || Ok("write".to_string()),
        ));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        scheduler.cancel();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 1,
                result: Err(ToolFailure::Cancelled),
                ..
            })
        ));
        read_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                result: Err(ToolFailure::Cancelled),
                ..
            })
        ));
    }

    #[tokio::test]
    async fn cancellation_discards_queued_started_event_and_scheduler_is_reusable() {
        let mut scheduler = Scheduler::new();
        let cancelled = invocation(0, ToolEffect::Read, None, || Ok("cancelled".to_string()));
        let cancelled_item_id = cancelled.item_id;
        scheduler.admit(cancelled);

        scheduler.cancel();

        assert!(scheduler.acknowledge_started(cancelled_item_id));
        assert!(matches!(
            scheduler.next_event().await,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                result: Err(ToolFailure::Cancelled),
                ..
            })
        ));
        assert!(scheduler.is_idle());
        assert_eq!(scheduler.next_event().await, None);

        scheduler.admit(invocation(1, ToolEffect::Read, None, || {
            Ok("reused".to_string())
        }));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 1, .. })
        ));
    }

    #[tokio::test]
    async fn configured_concurrency_caps_started_and_running_reads() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        let (first_release, first_wait) = mpsc::channel::<()>();
        let (second_release, second_wait) = mpsc::channel::<()>();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            first_wait.recv().unwrap();
            Ok("first".to_string())
        }));
        scheduler.admit(invocation(1, ToolEffect::Read, None, move || {
            second_wait.recv().unwrap();
            Ok("second".to_string())
        }));
        scheduler.admit(invocation(2, ToolEffect::Read, None, || {
            Ok("third".to_string())
        }));

        let _ = next_scheduler_event(&mut scheduler).await;
        let _ = next_scheduler_event(&mut scheduler).await;

        assert_eq!(
            scheduler
                .invocations
                .values()
                .filter(|s| matches!(s.stage, Stage::Starting | Stage::Running))
                .count(),
            2
        );
        assert_eq!(scheduler.invocations.len(), 3);
        assert!(scheduler.events.is_empty());
        first_release.send(()).unwrap();
        second_release.send(()).unwrap();
    }

    #[tokio::test]
    async fn completion_releases_slot_for_next_read() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let (first_release, first_wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            first_wait.recv().unwrap();
            Ok("first".to_string())
        }));
        scheduler.admit(invocation(1, ToolEffect::Read, None, || {
            Ok("second".to_string())
        }));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(scheduler.events.is_empty());

        first_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
    }

    #[tokio::test]
    async fn independent_reads_start_before_they_settle() {
        let mut scheduler = Scheduler::new();
        let (first_release, first_wait) = mpsc::channel();
        let (second_release, second_wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            first_wait.recv().unwrap();
            Ok("first".to_string())
        }));
        scheduler.admit(invocation(1, ToolEffect::Read, None, move || {
            second_wait.recv().unwrap();
            Ok("second".to_string())
        }));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
        first_release.send(()).unwrap();
        second_release.send(()).unwrap();
    }

    #[tokio::test]
    async fn ready_mutations_serialize_matching_targets() {
        let mut scheduler = Scheduler::new();
        let (first_release, first_wait) = mpsc::channel();
        scheduler.admit(invocation(
            0,
            ToolEffect::Mutation,
            Some("file.txt"),
            move || {
                first_wait.recv().unwrap();
                Ok("first".to_string())
            },
        ));
        scheduler.admit(invocation(
            1,
            ToolEffect::Mutation,
            Some("file.txt"),
            || Ok("second".to_string()),
        ));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        first_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
    }

    #[tokio::test]
    async fn distinct_targets_can_mutate_concurrently() {
        let mut scheduler = Scheduler::new();
        let (first_release, first_wait) = mpsc::channel();
        let (second_release, second_wait) = mpsc::channel();
        scheduler.admit(invocation(
            0,
            ToolEffect::Mutation,
            Some("first.txt"),
            move || {
                first_wait.recv().unwrap();
                Ok("first".to_string())
            },
        ));
        scheduler.admit(invocation(
            1,
            ToolEffect::Mutation,
            Some("second.txt"),
            move || {
                second_wait.recv().unwrap();
                Ok("second".to_string())
            },
        ));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
        first_release.send(()).unwrap();
        second_release.send(()).unwrap();
    }

    #[tokio::test]
    async fn finished_events_retain_provider_sequence_after_out_of_order_settlement() {
        let mut scheduler = Scheduler::new();
        let (first_release, first_wait) = mpsc::channel();
        let (second_release, second_wait) = mpsc::channel();
        scheduler.admit(invocation(4, ToolEffect::Read, None, move || {
            first_wait.recv().unwrap();
            Ok("first".to_string())
        }));
        scheduler.admit(invocation(9, ToolEffect::Read, None, move || {
            second_wait.recv().unwrap();
            Ok("second".to_string())
        }));

        let _ = next_scheduler_event(&mut scheduler).await;
        let _ = next_scheduler_event(&mut scheduler).await;
        second_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 9, .. })
        ));
        first_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 4, .. })
        ));
    }

    #[tokio::test]
    async fn opposite_effects_share_the_configured_capacity() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let (release, wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            wait.recv().unwrap();
            Ok("read".into())
        }));
        scheduler.admit(invocation(1, ToolEffect::Mutation, Some("file"), || {
            Ok("write".into())
        }));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(futures::poll!(Box::pin(scheduler.next_event())).is_pending());
        release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
        while next_scheduler_event(&mut scheduler).await.is_some() {}
    }

    #[tokio::test]
    async fn user_reads_have_priority_when_capacity_becomes_available() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let (release, wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            wait.recv().unwrap();
            Ok("provider".into())
        }));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        scheduler.admit(invocation(1, ToolEffect::Mutation, Some("file"), || {
            Ok("mutation".into())
        }));
        assert!(
            scheduler
                .admit_user_materialization(invocation(2, ToolEffect::Read, None, || Ok(
                    "user".into()
                )))
                .is_ok()
        );
        tokio::task::yield_now().await;
        release.send(()).unwrap();
        let mut started = Vec::new();
        while let Some(event) = next_scheduler_event(&mut scheduler).await {
            if let SchedulerEvent::Started { sequence, .. } = event {
                started.push(sequence);
            }
        }
        assert_eq!(started, [2, 1]);
    }

    #[tokio::test]
    async fn user_reads_can_use_free_capacity_alongside_provider_reads() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        let (release, wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            wait.recv().unwrap();
            Ok("provider".into())
        }));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(
            scheduler
                .admit_user_materialization(invocation(1, ToolEffect::Read, None, || Ok(
                    "user".into()
                )))
                .is_ok()
        );
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                sequence: 1,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        release.send(()).unwrap();
        while next_scheduler_event(&mut scheduler).await.is_some() {}
    }

    #[test]
    fn user_materialization_rejects_non_read_work_before_scheduling() {
        let mut scheduler = Scheduler::new();

        assert!(
            scheduler
                .admit_user_materialization(invocation(
                    0,
                    ToolEffect::Mutation,
                    Some("file.txt"),
                    || Ok("write".to_string()),
                ))
                .is_err()
        );
        assert!(scheduler.is_idle());
    }

    #[tokio::test]
    async fn ready_user_reads_precede_provider_reads_at_admission() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        scheduler.admit(invocation(0, ToolEffect::Read, None, || {
            Ok("provider".into())
        }));
        assert!(
            scheduler
                .admit_user_materialization(invocation(1, ToolEffect::Read, None, || Ok(
                    "user".into()
                )))
                .is_ok()
        );
        scheduler.admit(invocation(2, ToolEffect::Read, None, || {
            Ok("later provider".into())
        }));
        tokio::task::yield_now().await;
        let mut started = Vec::new();
        while let Some(event) = next_scheduler_event(&mut scheduler).await {
            if let SchedulerEvent::Started { sequence, .. } = event {
                started.push(sequence);
            }
        }
        assert_eq!(started, [1, 0, 2]);
    }

    #[tokio::test]
    async fn user_read_batches_respect_concurrency_and_settle_once() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let (first_release, first_wait) = mpsc::channel();
        assert!(
            scheduler
                .admit_user_materialization(invocation(0, ToolEffect::Read, None, move || {
                    first_wait.recv().unwrap();
                    Ok("first".to_string())
                }))
                .is_ok()
        );
        assert!(
            scheduler
                .admit_user_materialization(invocation(1, ToolEffect::Read, None, || {
                    Err(ToolFailure::NotFound)
                }))
                .is_ok()
        );

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                sequence: 0,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(scheduler.events.is_empty());
        first_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                sequence: 1,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 1,
                result: Err(ToolFailure::NotFound),
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert_eq!(scheduler.next_event().await, None);
    }

    #[tokio::test]
    async fn user_reads_can_overlap_mutations_and_survive_their_failure() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        let (release, wait) = mpsc::channel();
        scheduler.admit(invocation(
            0,
            ToolEffect::Mutation,
            Some("file"),
            move || {
                wait.recv().unwrap();
                Err(ToolFailure::Io)
            },
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(
            scheduler
                .admit_user_materialization(invocation(1, ToolEffect::Read, None, || Ok(
                    "snapshot".into()
                )))
                .is_ok()
        );
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
        release.send(()).unwrap();
        let mut finished = Vec::new();
        while let Some(event) = next_scheduler_event(&mut scheduler).await {
            if let SchedulerEvent::Finished {
                sequence, result, ..
            } = event
            {
                assert_eq!(result.is_ok(), sequence == 1);
                finished.push(sequence);
            }
        }
        finished.sort_unstable();
        assert_eq!(finished, [0, 1]);
    }

    #[tokio::test]
    async fn cancelled_user_read_settles_once_and_provider_work_resumes() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let read = invocation(0, ToolEffect::Read, None, || panic!("cancelled read ran"));
        read.cancellation.cancel();
        assert!(scheduler.admit_user_materialization(read).is_ok());
        scheduler.admit(invocation(1, ToolEffect::Read, None, || {
            Ok("provider".into())
        }));
        let mut finished = Vec::new();
        while let Some(event) = next_scheduler_event(&mut scheduler).await {
            match event {
                SchedulerEvent::Started { sequence, .. } => assert_eq!(sequence, 1),
                SchedulerEvent::Finished {
                    sequence, result, ..
                } => {
                    assert_eq!(result.is_ok(), sequence == 1);
                    finished.push(sequence);
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
        finished.sort_unstable();
        assert_eq!(finished, [0, 1]);
    }
    fn shell_invocation(
        sequence: usize,
        run: impl FnOnce(CancellationToken) -> ShellFuture + Send + 'static,
    ) -> ToolInvocation {
        ToolInvocation {
            sequence,
            item_id: Uuid::new_v4(),
            effect: ToolEffect::Read,
            mutation_key: None,
            cancellation: ToolCancellation::new(),
            run: InvocationRun::Shell(Box::new(move |cancellation, _output| run(cancellation))),
        }
    }

    #[tokio::test]
    async fn shell_uses_the_shared_configured_concurrency_limit() {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
            let mut releases = Vec::new();
            for sequence in 0..21 {
                let (release, wait) = tokio::sync::oneshot::channel();
                releases.push(release);
                scheduler.admit(shell_invocation(sequence, |_| Box::pin(async move {
                    wait.await.unwrap(); ShellResult::completed("", "", Some(0), None, false, false, false)
                })));
            }
            for (expected, release) in releases.into_iter().enumerate() {
                assert!(matches!(next_scheduler_event(&mut scheduler).await, Some(SchedulerEvent::Started { sequence, .. }) if sequence == expected));
                assert!(futures::poll!(Box::pin(scheduler.next_event())).is_pending());
                release.send(()).unwrap();
                assert!(matches!(next_scheduler_event(&mut scheduler).await, Some(SchedulerEvent::Finished { sequence, .. }) if sequence == expected));
            }
            assert!(scheduler.is_idle());
        }).await.unwrap();
    }

    #[tokio::test]
    async fn shell_cancellation_settles_active_and_queued_calls_exactly_once() {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let mut scheduler = Scheduler::new();
            for sequence in 0..21 {
                scheduler.admit(shell_invocation(sequence, |cancellation| {
                    Box::pin(async move {
                        cancellation.cancelled().await;
                        ShellResult::interrupted("partial", "")
                    })
                }));
            }
            for expected in 0..20 {
                assert!(matches!(
                    next_scheduler_event(&mut scheduler).await,
                    Some(SchedulerEvent::Started { sequence, .. }) if sequence == expected
                ));
            }
            scheduler.cancel();
            let mut finished = std::collections::BTreeSet::new();
            for _ in 0..21 {
                let Some(SchedulerEvent::Finished {
                    sequence,
                    outcome: CompletionOutcome::Shell(ShellResult::Interrupted { .. }),
                    ..
                }) = next_scheduler_event(&mut scheduler).await
                else {
                    panic!("cancelled calls must settle without starting queued work");
                };
                assert!(
                    finished.insert(sequence),
                    "duplicate completion for {sequence}"
                );
            }
            assert_eq!(finished, (0..21).collect());
            assert!(scheduler.is_idle());
            assert_eq!(scheduler.next_event().await, None);
        })
        .await
        .expect("shell cancellation did not settle the batch");
    }

    #[tokio::test]
    async fn cancelled_shell_returns_interrupted_outcome_with_partial_output() {
        let mut scheduler = Scheduler::new();
        let invocation = shell_invocation(0, |cancellation| {
            Box::pin(async move {
                cancellation.cancelled().await;
                ShellResult::interrupted("partial stdout", "partial stderr")
            })
        });
        let item_id = invocation.item_id;
        scheduler.admit(invocation);

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { item_id: event_item_id, .. }) if event_item_id == item_id
        ));
        scheduler.cancel();

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                item_id: event_item_id,
                outcome: CompletionOutcome::Shell(ShellResult::Interrupted { stdout, stderr }),
                ..
            }) if event_item_id == item_id && stdout == "partial stdout" && stderr == "partial stderr"
        ));
    }

    #[tokio::test]
    async fn shell_invocation_runs_asynchronously_and_returns_shell_outcome() {
        let workspace = tempfile::tempdir().unwrap();
        let mut scheduler = Scheduler::new();
        let invocation = ToolInvocation::shell(
            0,
            Uuid::new_v4(),
            ShellInput {
                command: "printf scheduler-shell".to_string(),
                timeout_ms: 1_000,
            },
            workspace.path().to_path_buf(),
            PathBuf::from("/bin/sh"),
        );
        scheduler.admit(invocation);

        let _ = next_scheduler_event(&mut scheduler).await;
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Output { chunks, .. })
                if chunks == vec![ShellOutputChunk::Stdout("scheduler-shell".to_string())]
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                outcome: CompletionOutcome::Shell(ShellResult::Completed { stdout, .. }),
                ..
            }) if stdout == "scheduler-shell"
        ));
    }
    #[test]
    fn user_materialization_rejects_shell_invocations() {
        let mut scheduler = Scheduler::new();
        let shell = shell_invocation(0, |_| Box::pin(async { unreachable!("must not execute") }));
        assert!(scheduler.admit_user_materialization(shell).is_err());
        assert!(scheduler.is_idle());
    }

    #[tokio::test]
    async fn user_reads_share_shell_capacity_and_preserve_metadata() {
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let (release, wait) = tokio::sync::oneshot::channel();
        scheduler.admit(shell_invocation(0, |_| {
            Box::pin(async move {
                wait.await.unwrap();
                ShellResult::completed("first", "", Some(0), None, false, false, false)
            })
        }));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        scheduler.admit(shell_invocation(2, |_| {
            Box::pin(async {
                ShellResult::completed("last", "", Some(0), None, false, false, false)
            })
        }));
        let mut read = invocation(1, ToolEffect::Read, None, || unreachable!());
        read.run = InvocationRun::File(Box::new(|_| {
            Ok(ToolOutput {
                text: "snapshot".into(),
                source_sha256: Some("source hash".into()),
                ..ToolOutput::default()
            })
        }));
        assert!(scheduler.admit_user_materialization(read).is_ok());
        tokio::task::yield_now().await;
        release.send(()).unwrap();
        let mut started = Vec::new();
        let mut snapshot_seen = false;
        while let Some(event) = next_scheduler_event(&mut scheduler).await {
            match event {
                SchedulerEvent::Started { sequence, .. } => started.push(sequence),
                SchedulerEvent::Finished {
                    sequence: 1,
                    result: Ok(output),
                    ..
                } => {
                    assert_eq!(output.source_sha256.as_deref(), Some("source hash"));
                    snapshot_seen = true;
                }
                _ => {}
            }
        }
        assert_eq!(started, [1, 2]);
        assert!(snapshot_seen);
    }
}

#[cfg(test)]
mod registered_tests {
    use super::*;
    use crate::tool::{ToolApproval, ToolDefinition, ToolEligibility};
    use serde_json::json;
    use uuid::Uuid;

    struct Fixture(ToolDefinition);
    #[async_trait::async_trait]
    impl Tool for Fixture {
        fn definition(&self) -> &ToolDefinition {
            &self.0
        }
        async fn execute(
            &self,
            args: Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            if args["panic_before"] == true {
                panic!("before gate");
            }
            if args["skip"] == true {
                return Ok("invalid success".into());
            }
            let mut gate = GateRequest::new(args.clone());
            gate.exclusive_resource = args["resource"].as_str().map(PathBuf::from);
            if args["approval"] == true {
                gate.approval = Some(ToolApproval {
                    title: "Review".into(),
                    details: args.clone(),
                });
            }
            context.permission(gate).await?;
            if args["panic_after"] == true {
                panic!("after gate");
            }
            if args["hold"] == true {
                context.report_progress("running".into());
                context.cancelled().await;
                return Err(ToolError::interrupted("partial".into()));
            }
            Ok("executed".into())
        }
    }
    fn invocation(sequence: usize, args: Value) -> ToolInvocation {
        ToolInvocation::registered(
            sequence,
            Uuid::new_v4(),
            Arc::new(Fixture(ToolDefinition {
                name: "runtime".into(),
                description: "test".into(),
                parameters: json!({"type":"object"}),
                eligibility: ToolEligibility::AllModes,
            })),
            args,
        )
    }
    async fn event(s: &mut Scheduler) -> SchedulerEvent {
        tokio::time::timeout(std::time::Duration::from_secs(2), s.next_event())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn approval_waiters_reserve_neither_capacity_nor_same_target() {
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let mut ids = Vec::new();
        for n in 0..6 {
            let call = invocation(n, json!({"approval":true,"resource":"same"}));
            ids.push(call.item_id());
            s.admit(call);
        }
        for _ in 0..6 {
            assert!(matches!(
                event(&mut s).await,
                SchedulerEvent::Prepared { .. }
            ));
        }
        assert!(
            s.invocations
                .values()
                .all(|state| state.stage == Stage::AwaitingApproval)
        );
        let ready = invocation(6, json!({"resource":"same"}));
        let id = ready.item_id();
        s.admit(ready);
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Prepared { item_id, .. } if item_id == id)
        );
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == id)
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), s.next_event())
                .await
                .is_err()
        );
        assert!(s.acknowledge_started(id));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { outcome: CompletionOutcome::Tool(result), .. } if result.status == ToolStatus::Completed)
        );
        let approved = ids.remove(0);
        assert!(s.release_approval(approved, true));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == approved)
        );
        assert!(s.acknowledge_started(approved));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, outcome: CompletionOutcome::Tool(result), .. } if item_id == approved && result.status == ToolStatus::Completed)
        );
        for id in ids {
            assert!(s.release_approval(id, false));
        }
        for _ in 0..5 {
            assert!(
                matches!(event(&mut s).await, SchedulerEvent::Finished { outcome: CompletionOutcome::Tool(result), .. } if result.status == ToolStatus::Denied)
            );
        }
        assert!(s.is_idle());
    }

    #[tokio::test]
    async fn active_resource_excludes_only_matching_calls_and_cancellation_drains() {
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        s.admit(invocation(0, json!({"resource":"same","hold":true})));
        loop {
            if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
                s.acknowledge_started(item_id);
                break;
            }
        }
        s.admit(invocation(1, json!({"resource":"same"})));
        s.admit(invocation(2, json!({"resource":"other"})));
        loop {
            match event(&mut s).await {
                SchedulerEvent::Started {
                    sequence, item_id, ..
                } => {
                    assert_eq!(sequence, 2);
                    s.acknowledge_started(item_id);
                }
                SchedulerEvent::Finished { sequence: 2, .. } => break,
                _ => {}
            }
        }
        s.cancel();
        let mut statuses = Vec::new();
        while let Some(event) = s.next_event().await {
            if let SchedulerEvent::Finished {
                sequence,
                outcome: CompletionOutcome::Tool(result),
                ..
            } = event
            {
                statuses.push((sequence, result.status));
                if sequence == 0 {
                    assert_eq!(result.output.unwrap().text, "partial");
                }
            }
        }
        statuses.sort_by_key(|v| v.0);
        assert_eq!(
            statuses,
            vec![(0, ToolStatus::Interrupted), (1, ToolStatus::Cancelled)]
        );
        assert!(s.is_idle());
    }

    #[tokio::test]
    async fn panics_and_protocol_failures_release_capacity_and_settle_once() {
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        for (n, args) in [
            json!({"panic_before":true}),
            json!({"panic_after":true}),
            json!({"skip":true}),
            json!({}),
        ]
        .into_iter()
        .enumerate()
        {
            s.admit(invocation(n, args));
        }
        let mut settled = Vec::new();
        while let Some(e) = s.next_event().await {
            match e {
                SchedulerEvent::Started { item_id, .. } => {
                    assert!(s.acknowledge_started(item_id));
                }
                SchedulerEvent::Finished {
                    sequence,
                    outcome: CompletionOutcome::Tool(result),
                    ..
                } => settled.push((sequence, result)),
                _ => {}
            }
        }
        settled.sort_by_key(|v| v.0);
        assert_eq!(settled.len(), 4);
        assert_eq!(settled[0].1.status, ToolStatus::Failed);
        assert_eq!(settled[1].1.status, ToolStatus::Failed);
        assert_eq!(settled[2].1.code.as_deref(), Some("protocol_error"));
        assert_eq!(settled[3].1.status, ToolStatus::Completed);
        assert!(s.is_idle());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn registered_write_and_edit_aliases_share_exclusion() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("target"), "old").unwrap();
        std::os::unix::fs::symlink("target", root.path().join("alias")).unwrap();
        let tools =
            crate::tool::file_tools(root.path(), &crate::config::ToolLimits::default()).unwrap();
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        s.admit(ToolInvocation::registered(
            0,
            first,
            tools[1].clone(),
            json!({"path":"alias","content":"written"}),
        ));
        assert!(matches!(
            event(&mut s).await,
            SchedulerEvent::Prepared { .. }
        ));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == first)
        );
        s.admit(ToolInvocation::registered(
            1,
            second,
            tools[2].clone(),
            json!({"path":"target","old_string":"written","new_string":"edited"}),
        ));
        assert!(matches!(
            event(&mut s).await,
            SchedulerEvent::Prepared { .. }
        ));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), s.next_event())
                .await
                .is_err()
        );
        assert!(s.acknowledge_started(first));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, outcome: CompletionOutcome::Tool(result), .. } if item_id == first && result.status == ToolStatus::Completed)
        );
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == second)
        );
        assert!(s.acknowledge_started(second));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, outcome: CompletionOutcome::Tool(result), .. } if item_id == second && result.status == ToolStatus::Completed)
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("target")).unwrap(),
            "edited"
        );
    }
}

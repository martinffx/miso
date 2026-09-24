use crate::agent::shell::{ShellErrorCode, ShellInput, ShellOutputChunk, ShellResult};
use crate::agent::tools::shell::{
    ShellOutputMonitor, ShellOutputSink, execute_shell_with_cancellation_and_output,
    shell_output_state,
};
use crate::agent::types::ItemId;
use crate::tool::{
    ResolvedPath, ToolArguments, ToolEffect, ToolFailure, edit_file_with_cancellation,
    read_file_with_metadata, write_file_with_cancellation,
};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolOutput {
    pub(crate) text: String,
    pub(crate) source_sha256: Option<String>,
}

impl From<String> for ToolOutput {
    fn from(text: String) -> Self {
        Self {
            text,
            source_sha256: None,
        }
    }
}

impl From<&str> for ToolOutput {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

pub(crate) type ToolResult = Result<ToolOutput, ToolFailure>;

const MAX_SHELL_CONCURRENCY: usize = 20;

const ACTIVE: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTING: u8 = 2;

type MutationKey = Option<PathBuf>;
type StartingInvocations = HashMap<ItemId, (MutationKey, ToolCancellation, ToolInvocation)>;
type RunningInvocations = HashMap<ItemId, RunningInvocation>;

#[derive(Clone)]
pub(crate) struct ToolCancellation {
    state: Arc<AtomicU8>,
    token: CancellationToken,
}

impl ToolCancellation {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(AtomicU8::new(ACTIVE)),
            token: CancellationToken::new(),
        }
    }

    pub(crate) fn cancel(&self) {
        if self
            .state
            .compare_exchange(ACTIVE, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.token.cancel();
        }
    }

    pub(crate) fn check(&self) -> Result<(), ToolFailure> {
        (self.state.load(Ordering::Acquire) != CANCELLED)
            .then_some(())
            .ok_or(ToolFailure::Cancelled)
    }

    pub(crate) fn begin_commit(&self) -> Result<(), ToolFailure> {
        self.state
            .compare_exchange(ACTIVE, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| ToolFailure::Cancelled)
    }

    fn token(&self) -> CancellationToken {
        self.token.clone()
    }
}

pub(crate) struct ToolInvocation {
    sequence: usize,
    item_id: ItemId,
    effect: ToolEffect,
    mutation_key: MutationKey,
    cancellation: ToolCancellation,
    run: InvocationRun,
}

#[allow(dead_code)]
enum InvocationRun {
    File(Box<dyn FnOnce(&ToolCancellation) -> ToolResult + Send>),
    Shell(Box<dyn FnOnce(CancellationToken, ShellOutputSink) -> ShellFuture + Send>),
}

type ShellFuture = Pin<Box<dyn Future<Output = ShellResult> + Send>>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CompletionOutcome {
    File(ToolResult),
    Shell(ShellResult),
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
        let effect = effect_for(&arguments);
        let mutation_key =
            (effect == ToolEffect::Mutation).then(|| path.mutation_key().to_path_buf());
        Self {
            sequence,
            item_id,
            effect,
            mutation_key,
            cancellation: ToolCancellation::new(),
            run: InvocationRun::File(Box::new(move |cancellation| {
                execute_tool(
                    arguments,
                    path,
                    cancellation,
                    edit_source_bytes,
                    edit_result_bytes,
                )
            })),
        }
    }

    #[allow(dead_code)]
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

    fn phase_kind(&self) -> PhaseKind {
        match &self.run {
            InvocationRun::File(_) => PhaseKind::File(self.effect),
            InvocationRun::Shell(_) => PhaseKind::Shell,
        }
    }

    fn is_shell(&self) -> bool {
        matches!(&self.run, InvocationRun::Shell(_))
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
    Started {
        sequence: usize,
        item_id: ItemId,
        work: SchedulerWork,
    },
    Output {
        item_id: ItemId,
        chunks: Vec<ShellOutputChunk>,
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
            Self::Started {
                work: SchedulerWork::UserMaterialization,
                ..
            } | Self::Finished {
                work: SchedulerWork::UserMaterialization,
                ..
            }
        )
    }
}

pub(crate) struct Scheduler {
    active: Option<ExecutionPhase>,
    queued: VecDeque<ExecutionPhase>,
    queued_user_materializations: VecDeque<ExecutionPhase>,
    tasks: JoinSet<Completion>,
    events: VecDeque<SchedulerEvent>,
    output_notify: Arc<Notify>,
    cancelled: bool,
    max_concurrency: usize,
}

impl Scheduler {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_max_concurrency(NonZeroUsize::MAX)
    }

    pub(crate) fn with_max_concurrency(max_concurrency: NonZeroUsize) -> Self {
        Self {
            active: None,
            queued: VecDeque::new(),
            queued_user_materializations: VecDeque::new(),
            tasks: JoinSet::new(),
            events: VecDeque::new(),
            output_notify: Arc::new(Notify::new()),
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
        if invocation.phase_kind() != PhaseKind::File(ToolEffect::Read) {
            return Err(invocation);
        }
        self.admit_with_work(invocation, SchedulerWork::UserMaterialization);
        Ok(())
    }

    fn admit_with_work(&mut self, invocation: ToolInvocation, work: SchedulerWork) {
        if self.cancelled {
            self.events.push_back(cancelled_event(invocation, work));
            return;
        }
        if let Some(active) = &mut self.active
            && self.queued.is_empty()
            && self.queued_user_materializations.is_empty()
            && active.work == work
            && active.kind == invocation.phase_kind()
        {
            active.pending.push_back(invocation);
            self.start_ready();
            return;
        }

        let queued = match work {
            SchedulerWork::ProviderTool => &mut self.queued,
            SchedulerWork::UserMaterialization => &mut self.queued_user_materializations,
        };
        if let Some(phase) = queued.back_mut()
            && phase.work == work
            && phase.kind == invocation.phase_kind()
        {
            phase.pending.push_back(invocation);
        } else {
            queued.push_back(ExecutionPhase::new(invocation, work));
        }
        self.start_next_phase();
    }

    pub(crate) fn cancel(&mut self) {
        if self.is_idle() {
            return;
        }
        self.cancelled = true;
        let retire_active = if let Some(active) = &mut self.active {
            for running in active.running.values() {
                running.cancellation.cancel();
            }
            self.events.extend(
                std::mem::take(&mut active.pending)
                    .into_iter()
                    .map(|invocation| cancelled_event(invocation, active.work)),
            );
            let starting = std::mem::take(&mut active.starting);
            self.events.retain(|event| {
                !matches!(event, SchedulerEvent::Started { item_id, .. } if starting.contains_key(item_id))
            });
            self.events.extend(
                starting
                    .into_values()
                    .map(|(_, _, invocation)| cancelled_event(invocation, active.work)),
            );
            active.running.is_empty()
        } else {
            false
        };
        if retire_active {
            self.active = None;
        }
        while let Some(mut phase) = self.queued.pop_front() {
            self.events.extend(
                phase
                    .pending
                    .drain(..)
                    .map(|invocation| cancelled_event(invocation, phase.work)),
            );
        }
        while let Some(mut phase) = self.queued_user_materializations.pop_front() {
            self.events.extend(
                phase
                    .pending
                    .drain(..)
                    .map(|invocation| cancelled_event(invocation, phase.work)),
            );
        }
    }

    pub(crate) fn cancel_provider_tools(&mut self) {
        if let Some(active) = &mut self.active
            && active.work == SchedulerWork::ProviderTool
        {
            for running in active.running.values() {
                running.cancellation.cancel();
            }
            self.events.extend(
                std::mem::take(&mut active.pending)
                    .into_iter()
                    .map(|invocation| cancelled_event(invocation, active.work)),
            );
            let starting = std::mem::take(&mut active.starting);
            self.events.retain(|event| {
                !matches!(event,
                SchedulerEvent::Started { item_id, .. } if starting.contains_key(item_id))
            });
            self.events.extend(
                starting
                    .into_values()
                    .map(|(_, _, invocation)| cancelled_event(invocation, active.work)),
            );
            if active.running.is_empty() {
                self.active = None;
            }
        }
        while let Some(mut phase) = self.queued.pop_front() {
            self.events.extend(
                phase
                    .pending
                    .drain(..)
                    .map(|invocation| cancelled_event(invocation, phase.work)),
            );
        }
        self.start_next_phase();
    }

    pub(crate) fn has_provider_work(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|phase| phase.work == SchedulerWork::ProviderTool)
            || !self.queued.is_empty()
            || self
                .events
                .iter()
                .any(|event| !event.is_user_materialization())
    }

    pub(crate) async fn next_event(&mut self) -> Option<SchedulerEvent> {
        if !self.events.is_empty() {
            return self.pop_event();
        }

        loop {
            let output_notify = Arc::clone(&self.output_notify);
            tokio::select! {
                biased;
                _ = output_notify.notified() => {
                    self.collect_shell_output();
                    if !self.events.is_empty() {
                        return self.pop_event();
                    }
                }
                completion = self.tasks.join_next_with_id() => {
                    let completion = match completion? {
                        Ok((_, completion)) => completion,
                        Err(error) => self.failed_completion(error.id())?,
                    };
                    let active = self
                        .active
                        .as_mut()
                        .expect("a completed task requires an active phase");
                    active.running.remove(&completion.item_id);
                    self.events.push_back(SchedulerEvent::Finished {
                        sequence: completion.sequence,
                        item_id: completion.item_id,
                        result: completion.result,
                        outcome: completion.outcome,
                        work: active.work,
                    });
                    if active.running.is_empty()
                        && active.starting.is_empty()
                        && active.pending.is_empty()
                    {
                        self.active = None;
                        self.start_next_phase();
                    } else {
                        self.start_ready();
                    }
                    return self.pop_event();
                }
            }
        }
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.active.is_none()
            && self.queued.is_empty()
            && self.queued_user_materializations.is_empty()
            && self.tasks.is_empty()
            && self.events.is_empty()
    }

    pub(crate) fn acknowledge_started(&mut self, item_id: ItemId) -> bool {
        let Some(active) = &mut self.active else {
            return self.cancelled;
        };
        let Some((mutation_key, cancellation, invocation)) = active.starting.remove(&item_id)
        else {
            return self.cancelled;
        };
        if invocation.is_shell() {
            let (output, monitor) = shell_output_state(Arc::clone(&self.output_notify));
            active.running.insert(
                item_id,
                RunningInvocation {
                    sequence: invocation.sequence,
                    mutation_key,
                    cancellation,
                    shell_output: Some(monitor),
                    task_id: self
                        .tasks
                        .spawn(Completion::from_shell(invocation, output))
                        .id(),
                },
            );
        } else {
            let sequence = invocation.sequence;
            let task_id = self
                .tasks
                .spawn_blocking(move || Completion::from_file(invocation))
                .id();
            active.running.insert(
                item_id,
                RunningInvocation {
                    sequence,
                    mutation_key,
                    cancellation,
                    shell_output: None,
                    task_id,
                },
            );
        }
        true
    }

    fn failed_completion(&self, task_id: tokio::task::Id) -> Option<Completion> {
        let (item_id, running) = self
            .active
            .as_ref()?
            .running
            .iter()
            .find(|(_, running)| running.task_id == task_id)?;
        let outcome = if running.shell_output.is_some() {
            CompletionOutcome::Shell(ShellResult::error(
                ShellErrorCode::IoFailed,
                "shell task failed before completion",
            ))
        } else {
            CompletionOutcome::File(Err(ToolFailure::Io))
        };
        Some(Completion {
            sequence: running.sequence,
            item_id: *item_id,
            result: legacy_result(&outcome),
            outcome,
        })
    }

    fn collect_shell_output(&mut self) {
        let Some(active) = &self.active else {
            return;
        };
        self.events
            .extend(active.running.iter().filter_map(|(item_id, running)| {
                running
                    .shell_output
                    .as_ref()
                    .and_then(ShellOutputMonitor::take_update)
                    .map(|chunks| SchedulerEvent::Output {
                        item_id: *item_id,
                        chunks,
                    })
            }));
    }

    fn start_next_phase(&mut self) {
        if self.active.is_none() {
            self.active = self
                .queued_user_materializations
                .pop_front()
                .or_else(|| self.queued.pop_front());
        }
        self.start_ready();
    }

    fn start_ready(&mut self) {
        let file_max_concurrency = self.max_concurrency;
        let Some(active) = &mut self.active else {
            return;
        };
        let max_concurrency = match active.kind {
            PhaseKind::File(_) => file_max_concurrency,
            PhaseKind::Shell => MAX_SHELL_CONCURRENCY,
        };
        let mut available = max_concurrency
            .saturating_sub(active.starting.len().saturating_add(active.running.len()));
        let mut pending = std::mem::take(&mut active.pending);
        while available > 0
            && let Some(invocation) = pending.pop_front()
        {
            let blocked = invocation.mutation_key.as_ref().is_some_and(|key| {
                active
                    .running
                    .values()
                    .any(|running| running.mutation_key.as_ref() == Some(key))
                    || active
                        .starting
                        .values()
                        .any(|(starting_key, _, _)| starting_key.as_ref() == Some(key))
            });
            if blocked {
                active.pending.push_back(invocation);
                continue;
            }

            let sequence = invocation.sequence;
            let item_id = invocation.item_id;
            active.starting.insert(
                item_id,
                (
                    invocation.mutation_key.clone(),
                    invocation.cancellation.clone(),
                    invocation,
                ),
            );
            self.events.push_back(SchedulerEvent::Started {
                sequence,
                item_id,
                work: active.work,
            });
            available -= 1;
        }
        active.pending.extend(pending);
    }

    fn pop_event(&mut self) -> Option<SchedulerEvent> {
        let event = self.events.pop_front();
        if event.is_some() && self.is_idle() {
            self.cancelled = false;
        }
        event
    }
}

fn cancelled_event(invocation: ToolInvocation, work: SchedulerWork) -> SchedulerEvent {
    let outcome = match invocation.run {
        InvocationRun::File(_) => CompletionOutcome::File(Err(ToolFailure::Cancelled)),
        InvocationRun::Shell(_) => CompletionOutcome::Shell(ShellResult::interrupted("", "")),
    };
    SchedulerEvent::Finished {
        sequence: invocation.sequence,
        item_id: invocation.item_id,
        result: legacy_result(&outcome),
        outcome,
        work,
    }
}

struct ExecutionPhase {
    work: SchedulerWork,
    kind: PhaseKind,
    pending: VecDeque<ToolInvocation>,
    starting: StartingInvocations,
    running: RunningInvocations,
}

struct RunningInvocation {
    sequence: usize,
    mutation_key: MutationKey,
    cancellation: ToolCancellation,
    shell_output: Option<ShellOutputMonitor>,
    task_id: tokio::task::Id,
}

impl ExecutionPhase {
    fn new(invocation: ToolInvocation, work: SchedulerWork) -> Self {
        Self {
            work,
            kind: invocation.phase_kind(),
            pending: VecDeque::from([invocation]),
            starting: HashMap::new(),
            running: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PhaseKind {
    File(ToolEffect),
    Shell,
}

struct Completion {
    sequence: usize,
    item_id: ItemId,
    result: ToolResult,
    outcome: CompletionOutcome,
}

impl Completion {
    fn from_file(invocation: ToolInvocation) -> Self {
        let ToolInvocation {
            sequence,
            item_id,
            cancellation,
            run,
            ..
        } = invocation;
        let InvocationRun::File(run) = run else {
            unreachable!("shell invocations run on the async runtime");
        };
        let outcome = CompletionOutcome::File(
            catch_unwind(AssertUnwindSafe(|| run(&cancellation)))
                .unwrap_or(Err(ToolFailure::Io))
                .and_then(|result| cancellation.check().map(|_| result)),
        );
        Self {
            sequence,
            item_id,
            result: legacy_result(&outcome),
            outcome,
        }
    }

    async fn from_shell(invocation: ToolInvocation, output: ShellOutputSink) -> Self {
        let ToolInvocation {
            sequence,
            item_id,
            cancellation,
            run,
            ..
        } = invocation;
        let InvocationRun::Shell(run) = run else {
            unreachable!("file invocations run on a blocking thread");
        };
        let outcome = CompletionOutcome::Shell(run(cancellation.token(), output).await);
        Self {
            sequence,
            item_id,
            result: legacy_result(&outcome),
            outcome,
        }
    }
}

fn legacy_result(outcome: &CompletionOutcome) -> ToolResult {
    match outcome {
        CompletionOutcome::File(result) => result.clone(),
        CompletionOutcome::Shell(result) => serde_json::to_string(result)
            .map(Into::into)
            .map_err(|_| ToolFailure::Io),
    }
}

fn effect_for(arguments: &ToolArguments) -> ToolEffect {
    match arguments {
        ToolArguments::Read(_) => ToolEffect::Read,
        ToolArguments::Write(_) | ToolArguments::Edit(_) => ToolEffect::Mutation,
    }
}

fn execute_tool(
    arguments: ToolArguments,
    path: ResolvedPath,
    cancellation: &ToolCancellation,
    edit_source_bytes: usize,
    edit_result_bytes: usize,
) -> ToolResult {
    match arguments {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;
    use std::sync::mpsc;
    use uuid::Uuid;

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
            assert!(scheduler.has_provider_work());
            release.send(()).unwrap();
            let Some(SchedulerEvent::Finished {
                result,
                sequence: 0,
                ..
            }) = next_scheduler_event(&mut scheduler).await
            else {
                panic!("expected provider completion");
            };
            if committing {
                assert_eq!(result, Ok("actual mutation result".into()));
            } else {
                assert_eq!(result, Err(ToolFailure::Cancelled));
            }
            assert!(!scheduler.has_provider_work());
            assert!(matches!(
                next_scheduler_event(&mut scheduler).await,
                Some(SchedulerEvent::Started { sequence: 1, .. })
            ));
            assert!(matches!(
                next_scheduler_event(&mut scheduler).await,
                Some(SchedulerEvent::Finished {
                    sequence: 1,
                    result: Ok(_),
                    ..
                })
            ));
            assert_eq!(scheduler.next_event().await, None);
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
    async fn join_error_settles_exact_running_item_and_retires_phase() {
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

        let active = scheduler.active.as_ref().unwrap();
        assert_eq!(active.starting.len() + active.running.len(), 2);
        assert_eq!(active.pending.len(), 1);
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
    async fn read_phase_starts_all_reads_before_they_settle() {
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
    async fn mutation_phase_serializes_matching_targets_in_provider_order() {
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
    async fn mutation_phase_starts_distinct_targets_concurrently() {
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
    async fn opposite_effects_wait_for_the_active_phase_to_drain() {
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
        scheduler.admit(invocation(2, ToolEffect::Read, None, || {
            Ok("later read".to_string())
        }));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        read_release.send(()).unwrap();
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
    async fn user_reads_leapfrog_queued_provider_phases_at_a_boundary() {
        let mut scheduler = Scheduler::new();
        let (provider_release, provider_wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            provider_wait.recv().unwrap();
            Ok("provider read".to_string())
        }));
        scheduler.admit(invocation(
            1,
            ToolEffect::Mutation,
            Some("file.txt"),
            || Ok("provider mutation".to_string()),
        ));
        assert!(
            scheduler
                .admit_user_materialization(invocation(2, ToolEffect::Read, None, || {
                    Ok("user read".to_string())
                }))
                .is_ok()
        );

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        provider_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                sequence: 2,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 2,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
    }

    #[tokio::test]
    async fn user_reads_do_not_join_an_active_provider_read_phase() {
        let mut scheduler = Scheduler::new();
        let (provider_release, provider_wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            provider_wait.recv().unwrap();
            Ok("provider read".to_string())
        }));
        assert!(
            scheduler
                .admit_user_materialization(invocation(1, ToolEffect::Read, None, || {
                    Ok("user read".to_string())
                }))
                .is_ok()
        );

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(scheduler.events.is_empty());
        provider_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                sequence: 1,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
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
    async fn queued_user_reads_boundary_later_provider_reads() {
        let mut scheduler = Scheduler::new();
        let (provider_release, provider_wait) = mpsc::channel();
        scheduler.admit(invocation(0, ToolEffect::Read, None, move || {
            provider_wait.recv().unwrap();
            Ok("provider read".to_string())
        }));
        assert!(
            scheduler
                .admit_user_materialization(invocation(1, ToolEffect::Read, None, || {
                    Ok("user read".to_string())
                }))
                .is_ok()
        );
        scheduler.admit(invocation(2, ToolEffect::Read, None, || {
            Ok("later provider read".to_string())
        }));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        provider_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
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
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 2, .. })
        ));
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
    async fn user_reads_wait_for_active_mutations_then_resume_provider_order_after_failure() {
        let mut scheduler = Scheduler::new();
        let (mutation_release, mutation_wait) = mpsc::channel();
        scheduler.admit(invocation(
            0,
            ToolEffect::Mutation,
            Some("file.txt"),
            move || {
                mutation_wait.recv().unwrap();
                Ok("mutation".to_string())
            },
        ));
        scheduler.admit(invocation(1, ToolEffect::Read, None, || {
            Ok("provider read".to_string())
        }));
        assert!(
            scheduler
                .admit_user_materialization(invocation(2, ToolEffect::Read, None, || {
                    Err(ToolFailure::NotFound)
                }))
                .is_ok()
        );

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(scheduler.events.is_empty());
        mutation_release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(event @ SchedulerEvent::Started { sequence: 2, .. }) if event.is_user_materialization()
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(event @ SchedulerEvent::Finished {
                sequence: 2,
                result: Err(ToolFailure::NotFound),
                ..
            }) if event.is_user_materialization()
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
    }

    #[tokio::test]
    async fn cancelled_user_read_settles_once_and_provider_work_resumes() {
        let mut scheduler = Scheduler::new();
        assert!(
            scheduler
                .admit_user_materialization(invocation(0, ToolEffect::Read, None, || {
                    Err(ToolFailure::Cancelled)
                }))
                .is_ok()
        );
        scheduler.admit(invocation(1, ToolEffect::Read, None, || {
            Ok("provider read".to_string())
        }));

        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                sequence: 0,
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                result: Err(ToolFailure::Cancelled),
                work: SchedulerWork::UserMaterialization,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started {
                sequence: 1,
                work: SchedulerWork::ProviderTool,
                ..
            })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 1,
                work: SchedulerWork::ProviderTool,
                ..
            })
        ));
        assert_eq!(scheduler.next_event().await, None);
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
    async fn shell_phase_limits_concurrency_and_starts_queued_calls_when_a_slot_opens() {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
            let mut releases = Vec::new();
            for sequence in 0..21 {
                let (release, wait) = tokio::sync::oneshot::channel();
                releases.push(release);
                scheduler.admit(shell_invocation(sequence, |_| {
                    Box::pin(async move {
                        wait.await.unwrap();
                        ShellResult::completed("", "", Some(0), None, false, false, false)
                    })
                }));
            }

            for expected in 0..20 {
                assert!(matches!(
                    next_scheduler_event(&mut scheduler).await,
                    Some(SchedulerEvent::Started { sequence, .. }) if sequence == expected
                ));
            }
            // No job can finish until released, so another ready event would exceed the cap.
            assert!(futures::poll!(Box::pin(scheduler.next_event())).is_pending());
            releases.remove(0).send(()).unwrap();
            assert!(matches!(
                next_scheduler_event(&mut scheduler).await,
                Some(SchedulerEvent::Finished { sequence: 0, .. })
            ));
            assert!(matches!(
                next_scheduler_event(&mut scheduler).await,
                Some(SchedulerEvent::Started { sequence: 20, .. })
            ));

            for release in releases {
                release.send(()).unwrap();
            }
            let mut finished = std::collections::BTreeSet::from([0]);
            for _ in 1..21 {
                let Some(SchedulerEvent::Finished { sequence, .. }) =
                    next_scheduler_event(&mut scheduler).await
                else {
                    panic!("expected exactly one completion per admitted job");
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
        .expect("shell queue did not make progress");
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
    async fn user_reads_run_between_shell_phases_and_preserve_metadata() {
        let mut scheduler = Scheduler::new();
        let (release, wait) = tokio::sync::oneshot::channel();
        scheduler.admit(shell_invocation(0, |_| {
            Box::pin(async move {
                wait.await.unwrap();
                ShellResult::completed("first", "", Some(0), None, false, false, false)
            })
        }));
        let mut read = invocation(1, ToolEffect::Read, None, || Ok("snapshot".to_string()));
        read.run = InvocationRun::File(Box::new(|_| {
            Ok(ToolOutput {
                text: "snapshot".into(),
                source_sha256: Some("source hash".into()),
            })
        }));
        assert!(scheduler.admit_user_materialization(read).is_ok());
        scheduler.admit(shell_invocation(2, |_| {
            Box::pin(async {
                ShellResult::completed("last", "", Some(0), None, false, false, false)
            })
        }));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(scheduler.events.is_empty());
        release.send(()).unwrap();
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                outcome: CompletionOutcome::Shell(_),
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
        assert!(matches!(next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished { sequence: 1, work: SchedulerWork::UserMaterialization,
                result: Ok(ToolOutput { source_sha256: Some(hash), .. }), .. }) if hash == "source hash"));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Started { sequence: 2, .. })
        ));
        assert!(matches!(
            next_scheduler_event(&mut scheduler).await,
            Some(SchedulerEvent::Finished {
                sequence: 2,
                outcome: CompletionOutcome::Shell(_),
                ..
            })
        ));
        assert!(scheduler.is_idle());
    }
}

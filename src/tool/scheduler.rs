use super::context::{GateMessage, GateRequest, ToolContext, ToolOrigin, ToolProgress};
use super::protocol::ToolResult;
use crate::agent::types::ItemId;
use crate::config::ToolLimits;
use crate::tool::{Tool, ToolError, ToolStatus};
use futures::FutureExt;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

pub(crate) use super::context::ToolCancellation;

pub(crate) struct ToolInvocation {
    sequence: usize,
    item_id: ItemId,
    cancellation: ToolCancellation,
    tool: Arc<dyn Tool>,
    arguments: Value,
}

impl ToolInvocation {
    pub(crate) fn registered(
        sequence: usize,
        item_id: ItemId,
        tool: Arc<dyn Tool>,
        arguments: Value,
    ) -> Self {
        Self {
            sequence,
            item_id,
            cancellation: ToolCancellation::new(),
            tool,
            arguments,
        }
    }

    #[cfg(test)]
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
    Progress {
        item_id: ItemId,
        progress: ToolProgress,
    },
    Finished {
        sequence: usize,
        item_id: ItemId,
        result: ToolResult,
        work: SchedulerWork,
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
    _registration: Arc<AdmissionRegistration>,
}

struct Completion {
    item_id: ItemId,
    result: ToolResult,
}

enum Signal {
    Gate(ItemId, GateMessage),
    Progress(ItemId, ToolProgress),
}

/// Process-wide execution capacity and mutation exclusion shared by local schedulers.
#[derive(Clone)]
pub(crate) struct SharedAdmission {
    state: Arc<Mutex<AdmissionState>>,
    changed: watch::Sender<()>,
}

struct AdmissionState {
    capacity: usize,
    active: HashMap<ItemId, Option<PathBuf>>,
    waiting: HashMap<ItemId, (SchedulerWork, Option<PathBuf>)>,
}

impl SharedAdmission {
    pub(crate) fn new(capacity: NonZeroUsize) -> Self {
        Self {
            state: Arc::new(Mutex::new(AdmissionState {
                capacity: capacity.get(),
                active: HashMap::new(),
                waiting: HashMap::new(),
            })),
            changed: watch::channel(()).0,
        }
    }

    fn queue(&self, id: ItemId, work: SchedulerWork, resource: Option<PathBuf>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .insert(id, (work, resource));
    }

    fn try_acquire(&self, id: ItemId) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some((work, resource)) = state.waiting.get(&id) else {
            return false;
        };
        let available = |resource: &Option<PathBuf>| {
            resource.as_ref().is_none_or(|key| {
                !state
                    .active
                    .values()
                    .any(|active| active.as_ref() == Some(key))
            })
        };
        if state.active.len() >= state.capacity || !available(resource) {
            return false;
        }
        if *work == SchedulerWork::ProviderTool
            && state.waiting.values().any(|(work, resource)| {
                *work == SchedulerWork::UserMaterialization && available(resource)
            })
        {
            return false;
        }
        let resource = resource.clone();
        state.waiting.remove(&id);
        state.active.insert(id, resource);
        drop(state);
        self.changed.send_replace(());
        true
    }

    fn remove_waiter(&self, id: ItemId) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .remove(&id);
        self.changed.send_replace(());
    }
}

// Both scheduler and task retain this registration. Detached tasks keep capacity
// reserved until their execution futures finish cleanup after scheduler shutdown.
struct AdmissionRegistration {
    shared: SharedAdmission,
    id: ItemId,
}

impl Drop for AdmissionRegistration {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active.remove(&self.id);
        state.waiting.remove(&self.id);
        drop(state);
        self.shared.changed.send_replace(());
    }
}

pub(crate) struct Scheduler {
    invocations: HashMap<ItemId, InvocationState>,
    ready: VecDeque<ItemId>,
    tasks: JoinSet<Completion>,
    events: VecDeque<SchedulerEvent>,
    signal_tx: mpsc::Sender<Signal>,
    signals: mpsc::Receiver<Signal>,
    cancelled: bool,
    limits: ToolLimits,
    admission: SharedAdmission,
    admission_changed: watch::Receiver<()>,
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        // Aborting a tool future cannot stop its spawn_blocking mutation or reap a
        // shell process. Let cooperative cancellation finish execution cleanup.
        self.cancel();
        self.tasks.detach_all();
    }
}

impl Scheduler {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_max_concurrency(NonZeroUsize::MAX)
    }

    #[cfg(test)]
    pub(crate) fn with_max_concurrency(max_concurrency: NonZeroUsize) -> Self {
        Self::with_limits(max_concurrency, &ToolLimits::default())
    }

    pub(crate) fn with_limits(max_concurrency: NonZeroUsize, limits: &ToolLimits) -> Self {
        Self::with_shared_admission_and_limits(SharedAdmission::new(max_concurrency), limits)
    }

    #[cfg(test)]
    pub(crate) fn with_shared_admission(admission: SharedAdmission) -> Self {
        Self::with_shared_admission_and_limits(admission, &ToolLimits::default())
    }

    pub(crate) fn with_shared_admission_and_limits(
        admission: SharedAdmission,
        limits: &ToolLimits,
    ) -> Self {
        let (signal_tx, signals) = mpsc::channel(limits.scheduler_signal_capacity);
        let admission_changed = admission.changed.subscribe();
        Self {
            invocations: HashMap::new(),
            ready: VecDeque::new(),
            tasks: JoinSet::new(),
            events: VecDeque::new(),
            signal_tx,
            signals,
            cancelled: false,
            admission,
            admission_changed,
            limits: limits.clone(),
        }
    }

    pub(crate) fn admit(&mut self, invocation: ToolInvocation) {
        self.admit_with_work(invocation, SchedulerWork::ProviderTool);
    }

    pub(crate) fn admit_user_materialization(&mut self, invocation: ToolInvocation) {
        self.admit_with_work(invocation, SchedulerWork::UserMaterialization);
    }

    fn admit_with_work(&mut self, invocation: ToolInvocation, work: SchedulerWork) {
        let item_id = invocation.item_id;
        if self.invocations.contains_key(&item_id) {
            return;
        }
        let admitted = Arc::new(AtomicBool::new(false));
        let cancellation = invocation.cancellation.clone();
        if self.cancelled {
            cancellation.cancel();
        }
        let registration = Arc::new(AdmissionRegistration {
            shared: self.admission.clone(),
            id: item_id,
        });
        let sequence = invocation.sequence;
        let task_id = self
            .tasks
            .spawn(run_invocation(
                invocation,
                self.signal_tx.clone(),
                Arc::clone(&admitted),
                Arc::clone(&registration),
                self.limits.clone(),
                work,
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
                _registration: registration,
            },
        );
    }

    /// Called only after the Agent has durably decided the batch and received its start command.
    pub(crate) fn release_approval(&mut self, item_id: ItemId, approved: bool) -> bool {
        let Some(state) = self.invocations.get_mut(&item_id) else {
            return false;
        };
        if state.stage != Stage::AwaitingApproval {
            return false;
        }
        if approved {
            state.stage = Stage::Ready;
            self.admission
                .queue(item_id, state.work, state.resource.clone());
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
                self.admission.remove_waiter(*id);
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
                _ = self.admission_changed.changed() => {},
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
                    result: shared_failure(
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
        let mut result = completion.result;
        if !state.admitted.load(Ordering::Acquire) && result.status == ToolStatus::Completed {
            result = shared_failure(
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
            result,
            work: state.work,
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
                self.events.push_back(SchedulerEvent::Prepared {
                    sequence: state.sequence,
                    item_id,
                    request: gate.request.clone(),
                    work: state.work,
                });
                state.gate = Some(gate);
                if state.stage == Stage::Ready {
                    self.admission
                        .queue(item_id, state.work, state.resource.clone());
                    self.ready.push_back(item_id);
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
        loop {
            let available = |id: &ItemId| {
                self.invocations.get(id).is_some_and(|candidate| {
                    candidate.stage == Stage::Ready && self.admission.try_acquire(*id)
                })
            };
            let next = self
                .ready
                .iter()
                .position(|id| {
                    self.invocations[id].work == SchedulerWork::UserMaterialization && available(id)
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
    _registration: Arc<AdmissionRegistration>,
    limits: ToolLimits,
    work: SchedulerWork,
) -> Completion {
    let item_id = invocation.item_id;
    let (mut context, mut runtime) = ToolContext::channel_with_limits(item_id, &limits);
    context.origin = match work {
        SchedulerWork::ProviderTool => ToolOrigin::Model,
        SchedulerWork::UserMaterialization => ToolOrigin::User,
    };
    context.cancellation = invocation.cancellation.clone();
    runtime.cancellation = invocation.cancellation.clone();
    let cancellation = invocation.cancellation.token();
    let run = invocation.tool.execute(invocation.arguments, context);
    let future = AssertUnwindSafe(run).catch_unwind();
    tokio::pin!(future);
    let mut requests_open = true;
    let mut progress_open = true;
    let mut cancellation_seen = false;
    let result = loop {
        tokio::select! {
            biased;
            _ = cancellation.cancelled(), if !cancellation_seen => {
                cancellation_seen = true;
                if !admitted.load(Ordering::Acquire) { break shared_failure(ToolError::cancelled(), false); }
            }
            outcome = &mut future => break ToolResult::from_execution(outcome.unwrap_or_else(|_| Err(ToolError::failure("io", "tool implementation panicked"))), admitted.load(Ordering::Acquire)),
            gate = runtime.requests.recv(), if requests_open => match gate {
                Some(gate) => { if signals.send(Signal::Gate(item_id, gate)).await.is_err() { break shared_failure(ToolError::cancelled(), false); } },
                None => requests_open = false,
            },
            progress = runtime.progress.recv(), if progress_open => match progress {
                Some(progress) => { let _ = signals.try_send(Signal::Progress(item_id, progress)); },
                None => progress_open = false,
            }
        }
    };
    Completion { item_id, result }
}

fn shared_failure(error: ToolError, started: bool) -> ToolResult {
    ToolResult::from_execution(Err(error), started)
}

#[cfg(test)]
mod registered_tests {
    use super::*;
    use crate::tool::{ToolApproval, ToolDefinition, ToolEligibility, ToolOutput, ToolScope};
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
            if args["unready"] == true {
                context.cancelled().await;
                context.check_cancelled()?;
            }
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
                scope: ToolScope::AllSessions,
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
    async fn shared_capacity_limits_and_cancellation_wake_other_schedulers() {
        for limit in [1, 128] {
            let admission = SharedAdmission::new(NonZeroUsize::new(limit).unwrap());
            let mut first = Scheduler::with_shared_admission(admission.clone());
            let mut second = Scheduler::with_shared_admission(admission);
            for n in 0..limit {
                first.admit(invocation(n, json!({"hold":true})));
            }
            let mut started = 0;
            while started < limit {
                if let SchedulerEvent::Started { item_id, .. } = event(&mut first).await {
                    assert!(first.acknowledge_started(item_id));
                    started += 1;
                }
            }
            second.admit(invocation(0, json!({})));
            assert!(matches!(
                event(&mut second).await,
                SchedulerEvent::Prepared { .. }
            ));
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(20), second.next_event())
                    .await
                    .is_err()
            );
            first.cancel();
            let drain = async { while first.next_event().await.is_some() {} };
            let resume = async {
                let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
                    panic!("expected start")
                };
                assert!(second.acknowledge_started(item_id));
                assert!(
                    matches!(event(&mut second).await, SchedulerEvent::Finished { result, .. } if result.status == ToolStatus::Completed)
                );
            };
            tokio::join!(drain, resume);
            assert!(first.is_idle() && second.is_idle());
        }
    }

    #[tokio::test]
    async fn shared_resources_exclude_matches_but_not_approval_waiters() {
        let admission = SharedAdmission::new(NonZeroUsize::new(2).unwrap());
        let mut first = Scheduler::with_shared_admission(admission.clone());
        let mut second = Scheduler::with_shared_admission(admission);
        first.admit(invocation(0, json!({"resource":"same","hold":true})));
        assert!(matches!(
            event(&mut first).await,
            SchedulerEvent::Prepared { .. }
        ));
        let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
            panic!("expected start")
        };
        first.acknowledge_started(item_id);
        second.admit(invocation(1, json!({"resource":"same","panic_after":true})));
        second.admit(invocation(2, json!({"resource":"other","approval":true})));
        second.admit(invocation(3, json!({"resource":"other"})));
        loop {
            match event(&mut second).await {
                SchedulerEvent::Started {
                    sequence, item_id, ..
                } => {
                    assert_eq!(sequence, 3);
                    second.acknowledge_started(item_id);
                }
                SchedulerEvent::Finished {
                    sequence: 3,
                    result,
                    ..
                } => {
                    assert_eq!(result.status, ToolStatus::Completed);
                    break;
                }
                _ => {}
            }
        }
        second.cancel();
        while let Some(event) = second.next_event().await {
            if let SchedulerEvent::Finished { result, .. } = event {
                assert_eq!(result.status, ToolStatus::Cancelled);
            }
        }
        first.cancel();
        while first.next_event().await.is_some() {}
    }

    #[tokio::test]
    async fn shared_user_reads_take_priority_over_other_schedulers() {
        let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let mut blocker = Scheduler::with_shared_admission(admission.clone());
        let mut provider = Scheduler::with_shared_admission(admission.clone());
        let mut user = Scheduler::with_shared_admission(admission.clone());
        blocker.admit(invocation(0, json!({})));
        assert!(matches!(
            event(&mut blocker).await,
            SchedulerEvent::Prepared { .. }
        ));
        let SchedulerEvent::Started { item_id, .. } = event(&mut blocker).await else {
            panic!("expected start")
        };
        provider.admit(invocation(1, json!({})));
        user.admit_user_materialization(invocation(2, json!({"hold":true})));
        assert!(matches!(
            event(&mut provider).await,
            SchedulerEvent::Prepared { .. }
        ));
        assert!(matches!(
            event(&mut user).await,
            SchedulerEvent::Prepared { .. }
        ));
        blocker.acknowledge_started(item_id);
        assert!(matches!(
            event(&mut blocker).await,
            SchedulerEvent::Finished { .. }
        ));
        // Poll provider work first, while a read in another scheduler is ready.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), provider.next_event())
                .await
                .is_err()
        );
        let SchedulerEvent::Started { item_id, .. } = event(&mut user).await else {
            panic!("expected read start")
        };
        user.acknowledge_started(item_id);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), provider.next_event())
                .await
                .is_err()
        );
        user.cancel();
        while user.next_event().await.is_some() {}
        let SchedulerEvent::Started { item_id, .. } = event(&mut provider).await else {
            panic!("expected provider start")
        };
        provider.acknowledge_started(item_id);
        assert!(matches!(
            event(&mut provider).await,
            SchedulerEvent::Finished { .. }
        ));
        let state = admission.state.lock().unwrap();
        assert!(state.active.is_empty() && state.waiting.is_empty());
    }

    #[tokio::test]
    async fn shared_completion_wakes_another_scheduler() {
        let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let mut first = Scheduler::with_shared_admission(admission.clone());
        let mut second = Scheduler::with_shared_admission(admission);
        first.admit(invocation(0, json!({})));
        assert!(matches!(
            event(&mut first).await,
            SchedulerEvent::Prepared { .. }
        ));
        let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
            panic!("expected start")
        };
        second.admit(invocation(1, json!({})));
        assert!(matches!(
            event(&mut second).await,
            SchedulerEvent::Prepared { .. }
        ));
        let finish = async {
            first.acknowledge_started(item_id);
            assert!(matches!(
                event(&mut first).await,
                SchedulerEvent::Finished { .. }
            ));
        };
        let resume = async {
            let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
                panic!("expected start")
            };
            second.acknowledge_started(item_id);
            assert!(matches!(
                event(&mut second).await,
                SchedulerEvent::Finished { .. }
            ));
        };
        tokio::join!(finish, resume);
    }

    #[tokio::test]
    async fn dropping_scheduler_releases_admission_after_task_cleanup() {
        let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let mut first = Scheduler::with_shared_admission(admission.clone());
        let mut second = Scheduler::with_shared_admission(admission.clone());
        first.admit(invocation(0, json!({"hold":true,"resource":"same"})));
        assert!(matches!(
            event(&mut first).await,
            SchedulerEvent::Prepared { .. }
        ));
        let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
            panic!("expected start")
        };
        first.acknowledge_started(item_id);
        second.admit(invocation(1, json!({"resource":"same"})));
        assert!(matches!(
            event(&mut second).await,
            SchedulerEvent::Prepared { .. }
        ));
        drop(first);
        let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
            panic!("expected start")
        };
        second.acknowledge_started(item_id);
        assert!(
            matches!(event(&mut second).await, SchedulerEvent::Finished { result, .. } if result.status == ToolStatus::Completed)
        );
        let state = admission.state.lock().unwrap();
        assert!(state.active.is_empty() && state.waiting.is_empty());
    }

    #[tokio::test]
    async fn dropped_scheduler_keeps_blocking_commit_reserved_until_cleanup() {
        struct BlockingMutation {
            definition: ToolDefinition,
            entered: Arc<tokio::sync::Notify>,
            release: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
        }
        #[async_trait::async_trait]
        impl Tool for BlockingMutation {
            fn definition(&self) -> &ToolDefinition {
                &self.definition
            }
            async fn execute(
                &self,
                args: Value,
                mut context: ToolContext,
            ) -> Result<ToolOutput, ToolError> {
                let mut gate = GateRequest::new(args);
                gate.exclusive_resource = Some(PathBuf::from("same"));
                context.permission(gate).await?;
                let cancellation = context.cancellation.clone();
                let entered = self.entered.clone();
                let release = self.release.clone();
                tokio::task::spawn_blocking(move || {
                    cancellation.begin_commit().unwrap();
                    entered.notify_one();
                    release
                        .lock()
                        .unwrap()
                        .recv_timeout(std::time::Duration::from_secs(2))
                        .unwrap();
                })
                .await
                .unwrap();
                Ok("committed".into())
            }
        }
        let admission = SharedAdmission::new(NonZeroUsize::new(2).unwrap());
        let mut first = Scheduler::with_shared_admission(admission.clone());
        let mut second = Scheduler::with_shared_admission(admission.clone());
        let entered = Arc::new(tokio::sync::Notify::new());
        let (release, receiver) = std::sync::mpsc::channel();
        first.admit(ToolInvocation::registered(
            0,
            Uuid::new_v4(),
            Arc::new(BlockingMutation {
                definition: ToolDefinition {
                    name: "mutation".into(),
                    description: "test".into(),
                    parameters: json!({}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                },
                entered: entered.clone(),
                release: Arc::new(Mutex::new(receiver)),
            }),
            json!({}),
        ));
        assert!(matches!(
            event(&mut first).await,
            SchedulerEvent::Prepared { .. }
        ));
        let SchedulerEvent::Started { item_id, .. } = event(&mut first).await else {
            panic!("expected start")
        };
        first.acknowledge_started(item_id);
        entered.notified().await;
        second.admit(invocation(1, json!({"resource":"same"})));
        assert!(matches!(
            event(&mut second).await,
            SchedulerEvent::Prepared { .. }
        ));
        drop(first);
        let blocked =
            tokio::time::timeout(std::time::Duration::from_millis(20), second.next_event()).await;
        release.send(()).unwrap();
        assert!(
            blocked.is_err(),
            "same-target work started before blocking commit cleanup"
        );
        let SchedulerEvent::Started { item_id, .. } = event(&mut second).await else {
            panic!("expected start after cleanup")
        };
        second.acknowledge_started(item_id);
        assert!(
            matches!(event(&mut second).await, SchedulerEvent::Finished { result, .. } if result.status == ToolStatus::Completed)
        );
        let state = admission.state.lock().unwrap();
        assert!(state.active.is_empty() && state.waiting.is_empty());
    }

    #[tokio::test]
    async fn shared_schedulers_apply_configured_progress_and_signal_limits() {
        let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let limits = ToolLimits {
            scheduler_signal_capacity: 1,
            progress_queue_capacity: 1,
            progress_text_bytes: 3,
            ..Default::default()
        };
        let mut root = Scheduler::with_shared_admission_and_limits(admission.clone(), &limits);
        let mut child = Scheduler::with_shared_admission_and_limits(admission, &limits);
        root.admit(invocation(0, json!({"hold": true})));
        child.admit(invocation(1, json!({"hold": true})));
        // The child is queued only after the root has acquired the shared slot.
        loop {
            match event(&mut root).await {
                SchedulerEvent::Started { item_id, .. } => {
                    assert!(root.acknowledge_started(item_id));
                }
                SchedulerEvent::Progress { progress, .. } => {
                    assert_eq!(progress.text, "run");
                    break;
                }
                _ => {}
            }
        }
        assert!(matches!(
            event(&mut child).await,
            SchedulerEvent::Prepared { .. }
        ));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), child.next_event())
                .await
                .is_err()
        );
        root.cancel();
        while root.next_event().await.is_some() {}
        loop {
            match event(&mut child).await {
                SchedulerEvent::Started { item_id, .. } => {
                    assert!(child.acknowledge_started(item_id));
                }
                SchedulerEvent::Progress { progress, .. } => {
                    assert_eq!(progress.text, "run");
                    break;
                }
                _ => {}
            }
        }
        child.cancel();
        while child.next_event().await.is_some() {}
    }

    #[tokio::test]
    async fn configured_single_slot_signals_settle_every_invocation() {
        let limits = crate::config::ToolLimits {
            scheduler_signal_capacity: 1,
            progress_queue_capacity: 1,
            ..Default::default()
        };
        let mut scheduler = Scheduler::with_limits(NonZeroUsize::new(2).unwrap(), &limits);
        for n in 0..8 {
            scheduler.admit(invocation(n, json!({})));
        }
        let mut finished = std::collections::HashSet::new();
        while finished.len() < 8 {
            match event(&mut scheduler).await {
                SchedulerEvent::Started { item_id, .. } => {
                    assert!(scheduler.acknowledge_started(item_id));
                }
                SchedulerEvent::Finished {
                    item_id, result, ..
                } => {
                    assert_eq!(result.status, ToolStatus::Completed);
                    assert!(finished.insert(item_id));
                }
                _ => {}
            }
        }
        assert!(scheduler.is_idle());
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
            matches!(event(&mut s).await, SchedulerEvent::Finished { result, .. } if result.status == ToolStatus::Completed)
        );
        let approved = ids.remove(0);
        assert!(s.release_approval(approved, true));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == approved)
        );
        assert!(s.acknowledge_started(approved));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, result, .. } if item_id == approved && result.status == ToolStatus::Completed)
        );
        for id in ids {
            assert!(s.release_approval(id, false));
        }
        for _ in 0..5 {
            assert!(
                matches!(event(&mut s).await, SchedulerEvent::Finished { result, .. } if result.status == ToolStatus::Denied)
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
                sequence, result, ..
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
                    sequence, result, ..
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
            matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, result, .. } if item_id == first && result.status == ToolStatus::Completed)
        );
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == second)
        );
        assert!(s.acknowledge_started(second));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { item_id, result, .. } if item_id == second && result.status == ToolStatus::Completed)
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("target")).unwrap(),
            "edited"
        );
    }
    #[tokio::test]
    async fn user_reads_share_shell_capacity_and_take_priority_without_preemption() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "fresh").unwrap();
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let shell_id = Uuid::new_v4();
        s.admit(ToolInvocation::registered(
            0,
            shell_id,
            crate::agent::tools::shell_tools(root.path().to_path_buf(), "/bin/sh".into()).remove(0),
            json!({"command":"printf output"}),
        ));
        assert!(matches!(
            event(&mut s).await,
            SchedulerEvent::Prepared { .. }
        ));
        assert!(s.release_approval(shell_id, true));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == shell_id)
        );
        s.admit(invocation(1, json!({"resource":"other"})));
        let read_id = Uuid::new_v4();
        s.admit_user_materialization(ToolInvocation::registered(
            2,
            read_id,
            Arc::new(crate::tool::ReadTool::new(root.path()).unwrap()),
            json!({"path":"file"}),
        ));
        for _ in 0..2 {
            assert!(matches!(
                event(&mut s).await,
                SchedulerEvent::Prepared { .. }
            ));
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), s.next_event())
                .await
                .is_err()
        );
        assert!(s.acknowledge_started(shell_id));
        let mut started = Vec::new();
        let mut finished = Vec::new();
        while let Some(event) = s.next_event().await {
            match event {
                SchedulerEvent::Started {
                    sequence, item_id, ..
                } => {
                    started.push(sequence);
                    assert!(s.acknowledge_started(item_id));
                }
                SchedulerEvent::Finished {
                    sequence, result, ..
                } => {
                    assert_eq!(result.status, ToolStatus::Completed);
                    if sequence == 2 {
                        let output = result.output.unwrap();
                        assert!(output.text.contains("fresh"));
                        assert!(output.source_sha256.is_some());
                    }
                    finished.push(sequence);
                }
                _ => {}
            }
        }
        assert_eq!(started, [2, 1]);
        assert_eq!(finished, [0, 2, 1]);
    }

    #[tokio::test]
    async fn provider_cancellation_preserves_running_user_work_and_scheduler_reuse() {
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(2).unwrap());
        let user = invocation(0, json!({"hold":true}));
        s.admit_user_materialization(user);
        s.admit(invocation(1, json!({"hold":true})));
        let mut started = 0;
        while started < 2 {
            if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
                assert!(s.acknowledge_started(item_id));
                started += 1;
            }
        }
        s.admit(invocation(2, json!({})));
        s.cancel_provider_tools();
        let mut settled = Vec::new();
        while settled.len() < 2 {
            if let SchedulerEvent::Finished {
                sequence, result, ..
            } = event(&mut s).await
            {
                settled.push((sequence, result.status));
            }
        }
        settled.sort_by_key(|entry| entry.0);
        assert_eq!(
            settled,
            [(1, ToolStatus::Interrupted), (2, ToolStatus::Cancelled)]
        );
        assert!(!s.has_provider_work());
        assert!(!s.is_idle());
        s.admit(invocation(3, json!({})));
        loop {
            match event(&mut s).await {
                SchedulerEvent::Started {
                    sequence: 3,
                    item_id,
                    ..
                } => {
                    assert!(s.acknowledge_started(item_id));
                }
                SchedulerEvent::Finished {
                    sequence: 3,
                    result,
                    ..
                } => {
                    assert_eq!(result.status, ToolStatus::Completed);
                    break;
                }
                _ => {}
            }
        }
        s.cancel();
        loop {
            if let SchedulerEvent::Finished {
                sequence, result, ..
            } = event(&mut s).await
            {
                assert_eq!(sequence, 0);
                assert_eq!(result.status, ToolStatus::Interrupted);
                break;
            }
        }
        assert!(s.is_idle());
        assert_eq!(s.next_event().await, None);
    }

    #[tokio::test]
    async fn aborted_task_settles_its_identity_and_releases_capacity() {
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        let call = invocation(3, json!({"hold":true}));
        let id = call.item_id();
        s.admit(call);
        loop {
            if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
                assert!(s.acknowledge_started(item_id));
                break;
            }
        }
        s.tasks.abort_all();
        loop {
            if let SchedulerEvent::Finished {
                item_id,
                sequence,
                result,
                ..
            } = event(&mut s).await
            {
                assert_eq!((item_id, sequence), (id, 3));
                assert_eq!(result.status, ToolStatus::Failed);
                break;
            }
        }
        assert!(s.is_idle());
        assert_eq!(s.next_event().await, None);
    }

    #[tokio::test]
    async fn cancellation_before_checkpoint_prevents_action_and_settles_once() {
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        s.admit(invocation(0, json!({"panic_after":true})));
        s.admit(invocation(1, json!({"panic_after":true})));
        loop {
            if matches!(event(&mut s).await, SchedulerEvent::Started { .. }) {
                break;
            }
        }
        s.cancel();
        s.cancel();
        let mut settled = Vec::new();
        while let Some(event) = s.next_event().await {
            match event {
                SchedulerEvent::Finished {
                    sequence, result, ..
                } => {
                    assert_eq!(result.status, ToolStatus::Cancelled);
                    settled.push(sequence);
                }
                SchedulerEvent::Started { .. } => panic!("cancelled work must not start"),
                _ => {}
            }
        }
        settled.sort();
        assert_eq!(settled, [0, 1]);
    }
    #[tokio::test]
    async fn ready_calls_bypass_earlier_calls_that_have_not_reached_the_gate() {
        let mut s = Scheduler::with_max_concurrency(NonZeroUsize::new(1).unwrap());
        s.admit(invocation(0, json!({"unready":true})));
        let ready = invocation(1, json!({}));
        let id = ready.item_id();
        s.admit(ready);
        assert!(matches!(
            event(&mut s).await,
            SchedulerEvent::Prepared { sequence: 1, .. }
        ));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Started { item_id, .. } if item_id == id)
        );
        assert!(s.acknowledge_started(id));
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { sequence:1, result, .. } if result.status == ToolStatus::Completed)
        );
        s.cancel();
        assert!(
            matches!(event(&mut s).await, SchedulerEvent::Finished { sequence:0, result, .. } if result.status == ToolStatus::Cancelled)
        );
        assert!(s.is_idle());
    }

    #[tokio::test]
    async fn cancellation_drains_committing_registered_tools_and_keeps_success() {
        struct Mutation {
            definition: ToolDefinition,
            committing: bool,
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }
        #[async_trait::async_trait]
        impl Tool for Mutation {
            fn definition(&self) -> &ToolDefinition {
                &self.definition
            }
            async fn execute(
                &self,
                args: Value,
                mut context: ToolContext,
            ) -> Result<ToolOutput, ToolError> {
                context.permission(GateRequest::new(args)).await?;
                if self.committing {
                    context.cancellation.begin_commit()?;
                }
                self.entered.notify_one();
                self.release.notified().await;
                context.check_cancelled()?;
                Ok("committed result".into())
            }
        }
        for committing in [false, true] {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let tool = Arc::new(Mutation {
                definition: ToolDefinition {
                    name: "mutation".into(),
                    description: "test".into(),
                    parameters: json!({}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                },
                committing,
                entered: entered.clone(),
                release: release.clone(),
            });
            let admission = SharedAdmission::new(NonZeroUsize::new(1).unwrap());
            let mut s = Scheduler::with_shared_admission(admission.clone());
            let mut waiting = Scheduler::with_shared_admission(admission);
            s.admit(ToolInvocation::registered(
                0,
                Uuid::new_v4(),
                tool,
                json!({}),
            ));
            loop {
                if let SchedulerEvent::Started { item_id, .. } = event(&mut s).await {
                    assert!(s.acknowledge_started(item_id));
                    break;
                }
            }
            entered.notified().await;
            waiting.admit(invocation(1, json!({})));
            assert!(matches!(
                event(&mut waiting).await,
                SchedulerEvent::Prepared { .. }
            ));
            s.cancel_provider_tools();
            assert!(!s.is_idle());
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(20), waiting.next_event())
                    .await
                    .is_err()
            );
            release.notify_one();
            let SchedulerEvent::Finished { result, .. } = event(&mut s).await else {
                panic!("expected completion")
            };
            assert_eq!(
                result.status,
                if committing {
                    ToolStatus::Completed
                } else {
                    ToolStatus::Interrupted
                }
            );
            if committing {
                assert_eq!(result.output.unwrap().text, "committed result");
            }
            assert!(s.is_idle());
            assert_eq!(s.next_event().await, None);
            let SchedulerEvent::Started { item_id, .. } = event(&mut waiting).await else {
                panic!("expected start after cleanup")
            };
            waiting.acknowledge_started(item_id);
            assert!(
                matches!(event(&mut waiting).await, SchedulerEvent::Finished { result, .. } if result.status == ToolStatus::Completed)
            );
        }
    }
}

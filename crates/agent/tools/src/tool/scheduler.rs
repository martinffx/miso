use super::context::{GateMessage, GateRequest, ToolContext, ToolOrigin, ToolProgress};
use super::protocol::ToolResult;
use crate::tool::{Tool, ToolError, ToolStatus};
use futures::FutureExt;
use miso_core::config::ToolLimits;
use miso_core::types::ItemId;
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

pub struct ToolInvocation {
    sequence: usize,
    item_id: ItemId,
    cancellation: ToolCancellation,
    tool: Arc<dyn Tool>,
    arguments: Value,
}

impl ToolInvocation {
    pub fn registered(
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
pub enum SchedulerWork {
    ProviderTool,
    UserMaterialization,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SchedulerEvent {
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
    pub fn is_user_materialization(&self) -> bool {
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

/// A scheduled tool's lifecycle. `AwaitingApproval`, `Ready` and `Starting` each carry the
/// `GateMessage` whose `decision` channel a later stage must resolve (send an approval/denial,
/// or simply drop it on cancellation) — a value can only exist in one of these stages holding a
/// real gate, so callers no longer need to guard against a missing one. `AwaitingApproval` also
/// carries the `exclusive_resource` extracted from the gate's request: it has to survive an
/// unbounded wait for the caller's approval decision before `SharedAdmission::queue` needs it,
/// once approval clears the item into `Ready`.
enum Stage {
    Preparing,
    AwaitingApproval {
        gate: GateMessage,
        resource: Option<PathBuf>,
    },
    Ready {
        gate: GateMessage,
    },
    Starting {
        gate: GateMessage,
    },
    Running,
    Cancelled,
}

struct InvocationState {
    sequence: usize,
    work: SchedulerWork,
    stage: Stage,
    cancellation: ToolCancellation,
    admitted: Arc<AtomicBool>,
    task_id: tokio::task::Id,
    _registration: Arc<AdmissionRegistration>,
}

struct Completion {
    item_id: ItemId,
    result: ToolResult,
}

enum Signal {
    Gate(ItemId, Box<GateMessage>),
    Progress(ItemId, ToolProgress),
}

/// Process-wide execution capacity and mutation exclusion shared by local schedulers.
#[derive(Clone)]
pub struct SharedAdmission {
    state: Arc<Mutex<AdmissionState>>,
    changed: watch::Sender<()>,
}

struct AdmissionState {
    capacity: usize,
    active: HashMap<ItemId, Option<PathBuf>>,
    waiting: HashMap<ItemId, (SchedulerWork, Option<PathBuf>)>,
}

impl SharedAdmission {
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            state: Arc::new(Mutex::new(AdmissionState {
                capacity: capacity.get(),
                active: HashMap::new(),
                waiting: HashMap::new(),
            })),
            changed: watch::channel(()).0,
        }
    }

    /// Changes the shared execution capacity for future admissions.
    pub(crate) fn set_capacity(&self, capacity: NonZeroUsize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.capacity == capacity.get() {
            return;
        }
        state.capacity = capacity.get();
        drop(state);
        self.changed.send_replace(());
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

pub struct Scheduler {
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

#[cfg(any(test, feature = "test-support"))]
impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new() -> Self {
        Self::with_max_concurrency(NonZeroUsize::MAX)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_max_concurrency(max_concurrency: NonZeroUsize) -> Self {
        Self::with_limits(max_concurrency, &ToolLimits::default())
    }

    pub fn with_limits(max_concurrency: NonZeroUsize, limits: &ToolLimits) -> Self {
        Self::with_shared_admission_and_limits(SharedAdmission::new(max_concurrency), limits)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_shared_admission(admission: SharedAdmission) -> Self {
        Self::with_shared_admission_and_limits(admission, &ToolLimits::default())
    }

    pub fn with_shared_admission_and_limits(
        admission: SharedAdmission,
        limits: &ToolLimits,
    ) -> Self {
        let (signal_tx, signals) = mpsc::channel(limits.scheduler_signal_capacity.get());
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

    /// Swaps in reloaded limits for future invocations; running calls keep their own snapshot.
    pub fn update_limits(&mut self, limits: &ToolLimits) {
        self.limits = limits.clone();
        self.admission.set_capacity(limits.concurrent_tools);
    }

    pub fn admit(&mut self, invocation: ToolInvocation) {
        self.admit_with_work(invocation, SchedulerWork::ProviderTool);
    }

    pub fn admit_user_materialization(&mut self, invocation: ToolInvocation) {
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
                admitted,
                task_id,
                _registration: registration,
            },
        );
    }

    /// Called only after the Agent has decided the call and received its start command.
    pub fn release_approval(&mut self, item_id: ItemId, approved: bool) -> bool {
        let Some(state) = self.invocations.get_mut(&item_id) else {
            return false;
        };
        match std::mem::replace(&mut state.stage, Stage::Cancelled) {
            Stage::AwaitingApproval { gate, resource } => {
                if approved {
                    self.admission.queue(item_id, state.work, resource);
                    state.stage = Stage::Ready { gate };
                    self.ready.push_back(item_id);
                } else {
                    // Stage is already Cancelled from the replace above; only the decision
                    // send still needs to happen before `gate` is dropped.
                    let _ = gate
                        .decision
                        .send(Err(ToolError::denied("tool execution denied")));
                }
            }
            // A release for an item that isn't (or is no longer) awaiting approval is a stale
            // or duplicate call, not an illegal state to construct: put the stage back.
            other => {
                state.stage = other;
                return false;
            }
        }
        self.start_ready();
        true
    }

    pub fn cancel(&mut self) {
        if self.is_idle() {
            return;
        }
        self.cancelled = true;
        self.cancel_work(|_, _| true);
    }

    pub fn cancel_provider_tools(&mut self) {
        self.cancel_work(|_, work| work == SchedulerWork::ProviderTool);
        self.start_ready();
    }

    /// Cancellation from an MCP caller addresses only its own invocation.
    pub fn cancel_item(&mut self, item_id: ItemId) {
        self.cancel_work(|id, _| id == item_id);
        self.start_ready();
    }

    fn cancel_work(&mut self, selected: impl Fn(ItemId, SchedulerWork) -> bool) {
        for (id, state) in &mut self.invocations {
            if !selected(*id, state.work) {
                continue;
            }
            state.cancellation.cancel();
            if !matches!(state.stage, Stage::Running) {
                self.admission.remove_waiter(*id);
                // Reassigning drops whatever gate the previous stage held, resolving its
                // oneshot the same way the old explicit `.take()` did: no response sent.
                state.stage = Stage::Cancelled;
                self.ready.retain(|queued| queued != id);
                self.events.retain(|event| !matches!(event, SchedulerEvent::Started { item_id, .. } | SchedulerEvent::Prepared { item_id, .. } if item_id == id));
            }
        }
    }

    /// Whether a provider tool is running, queued or has a result to hand out. `Progress` does not
    /// say whose it is and need not: a tool's own is followed by its `Finished`.
    pub fn has_provider_work(&self) -> bool {
        self.invocations
            .values()
            .any(|state| state.work == SchedulerWork::ProviderTool)
            || self
                .events
                .iter()
                .filter(|event| !matches!(event, SchedulerEvent::Progress { .. }))
                .any(|event| !event.is_user_materialization())
    }

    pub fn is_idle(&self) -> bool {
        self.invocations.is_empty() && self.tasks.is_empty() && self.events.is_empty()
    }

    pub async fn next_event(&mut self) -> Option<SchedulerEvent> {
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
        if !state.admitted.load(Ordering::Acquire) && result.status() == ToolStatus::Completed {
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
                // Guards against a duplicate Gate signal for an item that already left
                // Preparing: without it, a second signal would clobber the live gate that an
                // AwaitingApproval/Ready/Starting stage already owns.
                if !matches!(state.stage, Stage::Preparing) {
                    return;
                }
                let resource = gate.request.exclusive_resource.clone();
                self.events.push_back(SchedulerEvent::Prepared {
                    sequence: state.sequence,
                    item_id,
                    request: gate.request.clone(),
                    work: state.work,
                });
                if gate.request.approval.is_some() {
                    state.stage = Stage::AwaitingApproval {
                        gate: *gate,
                        resource,
                    };
                } else {
                    state.stage = Stage::Ready { gate: *gate };
                    self.admission.queue(item_id, state.work, resource);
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
                    matches!(candidate.stage, Stage::Ready { .. })
                        && self.admission.try_acquire(*id)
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
            let Some(state) = self.invocations.get_mut(&item_id) else {
                continue;
            };
            // `available` only ever selects ids still in `Stage::Ready`; anything else is put
            // back untouched.
            match std::mem::replace(&mut state.stage, Stage::Cancelled) {
                Stage::Ready { gate } => {
                    state.stage = Stage::Starting { gate };
                    self.events.push_back(SchedulerEvent::Started {
                        sequence: state.sequence,
                        item_id,
                        work: state.work,
                    });
                }
                other => state.stage = other,
            }
        }
    }

    /// Refuses to start a call the Session no longer wants run: the tool sees a cancelled gate
    /// and never executes. A call that is not waiting to start is left as it is.
    pub fn reject_started(&mut self, item_id: ItemId) {
        let Some(state) = self.invocations.get_mut(&item_id) else {
            return;
        };
        match std::mem::replace(&mut state.stage, Stage::Cancelled) {
            Stage::Starting { gate } => {
                let _ = gate.decision.send(Err(ToolError::cancelled()));
            }
            other => state.stage = other,
        }
    }

    pub fn acknowledge_started(&mut self, item_id: ItemId) -> bool {
        let Some(state) = self.invocations.get_mut(&item_id) else {
            return self.cancelled;
        };
        // `Stage::Starting` is only ever constructed with a real gate, so extracting it here
        // can't fail the way the old `Option::take()` could.
        match std::mem::replace(&mut state.stage, Stage::Running) {
            Stage::Starting { gate } => {
                state.admitted.store(true, Ordering::Release);
                gate.decision.send(Ok(())).is_ok()
            }
            other => {
                state.stage = other;
                self.cancelled || matches!(state.stage, Stage::Cancelled)
            }
        }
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
    let origin = match work {
        SchedulerWork::ProviderTool => ToolOrigin::Model,
        SchedulerWork::UserMaterialization => ToolOrigin::User,
    };
    let (context, mut runtime) =
        ToolContext::channel_with_limits(item_id, &limits, origin, invocation.cancellation.clone());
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
                Some(gate) => { if signals.send(Signal::Gate(item_id, Box::new(gate))).await.is_err() { break shared_failure(ToolError::cancelled(), false); } },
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
mod registered_tests;

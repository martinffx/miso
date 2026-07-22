use crate::agent::types::ItemId;
use crate::tool::{
    ResolvedPath, ToolArguments, ToolEffect, ToolFailure, edit_file_with_cancellation, read_file,
    write_file_with_cancellation,
};
use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::task::JoinSet;

pub(crate) type ToolResult = Result<String, ToolFailure>;

const ACTIVE: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTING: u8 = 2;

#[derive(Clone)]
pub(crate) struct ToolCancellation(Arc<AtomicU8>);

impl ToolCancellation {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicU8::new(ACTIVE)))
    }

    pub(crate) fn cancel(&self) {
        let _ = self
            .0
            .compare_exchange(ACTIVE, CANCELLED, Ordering::AcqRel, Ordering::Acquire);
    }

    pub(crate) fn check(&self) -> Result<(), ToolFailure> {
        (self.0.load(Ordering::Acquire) != CANCELLED)
            .then_some(())
            .ok_or(ToolFailure::Cancelled)
    }

    pub(crate) fn begin_commit(&self) -> Result<(), ToolFailure> {
        self.0
            .compare_exchange(ACTIVE, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| ToolFailure::Cancelled)
    }
}

pub(crate) struct ToolInvocation {
    sequence: usize,
    item_id: ItemId,
    effect: ToolEffect,
    mutation_key: Option<PathBuf>,
    cancellation: ToolCancellation,
    run: Box<dyn FnOnce(&ToolCancellation) -> ToolResult + Send>,
}

impl ToolInvocation {
    pub(crate) fn new(
        sequence: usize,
        item_id: ItemId,
        arguments: ToolArguments,
        path: ResolvedPath,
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
            run: Box::new(move |cancellation| execute_tool(arguments, path, cancellation)),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SchedulerEvent {
    Started {
        sequence: usize,
        item_id: ItemId,
    },
    Finished {
        sequence: usize,
        item_id: ItemId,
        result: ToolResult,
    },
}

pub(crate) struct Scheduler {
    active: Option<ExecutionPhase>,
    queued: VecDeque<ExecutionPhase>,
    tasks: JoinSet<Completion>,
    events: VecDeque<SchedulerEvent>,
    cancelled: bool,
}

impl Scheduler {
    pub(crate) fn new() -> Self {
        Self {
            active: None,
            queued: VecDeque::new(),
            tasks: JoinSet::new(),
            events: VecDeque::new(),
            cancelled: false,
        }
    }

    pub(crate) fn admit(&mut self, invocation: ToolInvocation) {
        if self.cancelled {
            self.events.push_back(cancelled_event(invocation));
            return;
        }
        if let Some(active) = &mut self.active
            && self.queued.is_empty()
            && active.effect == invocation.effect
        {
            active.pending.push_back(invocation);
            self.start_ready();
            return;
        }

        if let Some(phase) = self.queued.back_mut()
            && phase.effect == invocation.effect
        {
            phase.pending.push_back(invocation);
        } else {
            self.queued.push_back(ExecutionPhase::new(invocation));
        }
        self.start_next_phase();
    }

    pub(crate) fn cancel(&mut self) {
        if self.is_idle() {
            return;
        }
        self.cancelled = true;
        if let Some(active) = &mut self.active {
            for (_, cancellation) in active.running.values() {
                cancellation.cancel();
            }
            self.events.extend(
                std::mem::take(&mut active.pending)
                    .into_iter()
                    .map(cancelled_event),
            );
            self.events.extend(
                std::mem::take(&mut active.starting)
                    .into_values()
                    .map(|(_, _, invocation)| cancelled_event(invocation)),
            );
        }
        while let Some(mut phase) = self.queued.pop_front() {
            self.events
                .extend(phase.pending.drain(..).map(cancelled_event));
        }
    }

    pub(crate) async fn next_event(&mut self) -> Option<SchedulerEvent> {
        if let Some(event) = self.events.pop_front() {
            return Some(event);
        }

        let completion = self.tasks.join_next().await?.ok()?;
        let active = self
            .active
            .as_mut()
            .expect("a completed task requires an active phase");
        active.running.remove(&completion.item_id);
        self.events.push_back(SchedulerEvent::Finished {
            sequence: completion.sequence,
            item_id: completion.item_id,
            result: completion.result,
        });
        if active.running.is_empty() && active.starting.is_empty() && active.pending.is_empty() {
            self.active = None;
            self.start_next_phase();
        } else {
            self.start_ready();
        }
        let event = self.events.pop_front();
        if self.is_idle() {
            self.cancelled = false;
        }
        event
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.active.is_none()
            && self.queued.is_empty()
            && self.tasks.is_empty()
            && self.events.is_empty()
    }

    pub(crate) fn acknowledge_started(&mut self, item_id: ItemId) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        let Some((mutation_key, cancellation, invocation)) = active.starting.remove(&item_id)
        else {
            return false;
        };
        active.running.insert(item_id, (mutation_key, cancellation));
        self.tasks
            .spawn_blocking(move || Completion::from(invocation));
        true
    }

    fn start_next_phase(&mut self) {
        if self.active.is_none() {
            self.active = self.queued.pop_front();
        }
        self.start_ready();
    }

    fn start_ready(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        let mut pending = std::mem::take(&mut active.pending);
        while let Some(invocation) = pending.pop_front() {
            let blocked = invocation.mutation_key.as_ref().is_some_and(|key| {
                active
                    .running
                    .values()
                    .any(|(running_key, _)| running_key.as_ref() == Some(key))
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
            self.events
                .push_back(SchedulerEvent::Started { sequence, item_id });
        }
    }
}

fn cancelled_event(invocation: ToolInvocation) -> SchedulerEvent {
    SchedulerEvent::Finished {
        sequence: invocation.sequence,
        item_id: invocation.item_id,
        result: Err(ToolFailure::Cancelled),
    }
}

struct ExecutionPhase {
    effect: ToolEffect,
    pending: VecDeque<ToolInvocation>,
    starting: HashMap<ItemId, (Option<PathBuf>, ToolCancellation, ToolInvocation)>,
    running: HashMap<ItemId, (Option<PathBuf>, ToolCancellation)>,
}

impl ExecutionPhase {
    fn new(invocation: ToolInvocation) -> Self {
        Self {
            effect: invocation.effect,
            pending: VecDeque::from([invocation]),
            starting: HashMap::new(),
            running: HashMap::new(),
        }
    }
}

struct Completion {
    sequence: usize,
    item_id: ItemId,
    result: ToolResult,
}

impl From<ToolInvocation> for Completion {
    fn from(invocation: ToolInvocation) -> Self {
        let ToolInvocation {
            sequence,
            item_id,
            cancellation,
            run,
            ..
        } = invocation;
        Self {
            sequence,
            item_id,
            result: catch_unwind(AssertUnwindSafe(|| run(&cancellation)))
                .unwrap_or(Err(ToolFailure::Io))
                .and_then(|result| cancellation.check().map(|_| result)),
        }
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
) -> ToolResult {
    match arguments {
        ToolArguments::Read(arguments) => read_file(&arguments, &path),
        ToolArguments::Write(arguments) => {
            write_file_with_cancellation(&arguments, &path, cancellation)
        }
        ToolArguments::Edit(arguments) => {
            edit_file_with_cancellation(&arguments, &path, cancellation)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use uuid::Uuid;

    fn invocation(
        sequence: usize,
        effect: ToolEffect,
        mutation_key: Option<&str>,
        run: impl FnOnce() -> ToolResult + Send + 'static,
    ) -> ToolInvocation {
        ToolInvocation {
            sequence,
            item_id: Uuid::new_v4(),
            effect,
            mutation_key: mutation_key.map(PathBuf::from),
            cancellation: ToolCancellation::new(),
            run: Box::new(move |_| run()),
        }
    }

    async fn next_scheduler_event(scheduler: &mut Scheduler) -> Option<SchedulerEvent> {
        let event = scheduler.next_event().await;
        if let Some(SchedulerEvent::Started { item_id, .. }) = &event {
            assert!(scheduler.acknowledge_started(*item_id));
        }
        event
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
}

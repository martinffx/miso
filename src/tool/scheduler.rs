use crate::agent::types::ItemId;
use crate::tool::{
    ResolvedPath, ToolArguments, ToolEffect, ToolFailure, edit_file_with_cancellation,
    read_file_with_metadata, write_file_with_cancellation,
};
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::task::JoinSet;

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
            run: Box::new(move |cancellation| {
                execute_tool(
                    arguments,
                    path,
                    cancellation,
                    edit_source_bytes,
                    edit_result_bytes,
                )
            }),
        }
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
        if invocation.effect != ToolEffect::Read {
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
            && active.effect == invocation.effect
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
            && phase.effect == invocation.effect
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
            for (_, cancellation) in active.running.values() {
                cancellation.cancel();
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
            for (_, cancellation) in active.running.values() {
                cancellation.cancel();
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

        let completion = self.tasks.join_next().await?.ok()?;
        let active = self
            .active
            .as_mut()
            .expect("a completed task requires an active phase");
        active.running.remove(&completion.item_id);
        let work = active.work;
        self.events.push_back(SchedulerEvent::Finished {
            sequence: completion.sequence,
            item_id: completion.item_id,
            result: completion.result,
            work,
        });
        if active.running.is_empty() && active.starting.is_empty() && active.pending.is_empty() {
            self.active = None;
            self.start_next_phase();
        } else {
            self.start_ready();
        }
        self.pop_event()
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
        active.running.insert(item_id, (mutation_key, cancellation));
        self.tasks
            .spawn_blocking(move || Completion::from(invocation));
        true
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
        let max_concurrency = self.max_concurrency;
        let Some(active) = &mut self.active else {
            return;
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
    SchedulerEvent::Finished {
        sequence: invocation.sequence,
        item_id: invocation.item_id,
        result: Err(ToolFailure::Cancelled),
        work,
    }
}

struct ExecutionPhase {
    work: SchedulerWork,
    effect: ToolEffect,
    pending: VecDeque<ToolInvocation>,
    starting: HashMap<ItemId, (Option<PathBuf>, ToolCancellation, ToolInvocation)>,
    running: HashMap<ItemId, (Option<PathBuf>, ToolCancellation)>,
}

impl ExecutionPhase {
    fn new(invocation: ToolInvocation, work: SchedulerWork) -> Self {
        Self {
            work,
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
            run: Box::new(move |_| run().map(Into::into)),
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
            provider.run = Box::new(move |cancellation| {
                if committing {
                    cancellation.begin_commit()?;
                }
                entered_tx.send(()).unwrap();
                wait.recv().unwrap();
                Ok("actual mutation result".into())
            });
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
}

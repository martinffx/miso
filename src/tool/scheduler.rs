use crate::agent::types::ItemId;
use crate::tool::{
    ResolvedPath, ToolArguments, ToolEffect, ToolFailure, edit_file, read_file, write_file,
};
use std::collections::{HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use tokio::task::JoinSet;

pub(crate) type ToolResult = Result<String, ToolFailure>;

pub(crate) struct ToolInvocation {
    sequence: usize,
    item_id: ItemId,
    effect: ToolEffect,
    mutation_key: Option<PathBuf>,
    run: Box<dyn FnOnce() -> ToolResult + Send>,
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
            run: Box::new(move || execute_tool(arguments, path)),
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
}

impl Scheduler {
    pub(crate) fn new() -> Self {
        Self {
            active: None,
            queued: VecDeque::new(),
            tasks: JoinSet::new(),
            events: VecDeque::new(),
        }
    }

    pub(crate) fn admit(&mut self, invocation: ToolInvocation) {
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

    pub(crate) async fn next_event(&mut self) -> Option<SchedulerEvent> {
        if let Some(event) = self.events.pop_front() {
            return Some(event);
        }

        let completion = self.tasks.join_next().await?.ok()?;
        let active = self
            .active
            .as_mut()
            .expect("a completed task requires an active phase");
        active.running -= 1;
        if let Some(mutation_key) = completion.mutation_key.as_ref() {
            active.running_mutations.remove(mutation_key);
        }
        self.events.push_back(SchedulerEvent::Finished {
            sequence: completion.sequence,
            item_id: completion.item_id,
            result: completion.result,
        });
        if active.running == 0 && active.pending.is_empty() {
            self.active = None;
            self.start_next_phase();
        } else {
            self.start_ready();
        }
        self.events.pop_front()
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.active.is_none()
            && self.queued.is_empty()
            && self.tasks.is_empty()
            && self.events.is_empty()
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
            let blocked = invocation
                .mutation_key
                .as_ref()
                .is_some_and(|key| active.running_mutations.contains(key));
            if blocked {
                active.pending.push_back(invocation);
                continue;
            }

            if let Some(key) = invocation.mutation_key.clone() {
                active.running_mutations.insert(key);
            }
            active.running += 1;
            self.events.push_back(SchedulerEvent::Started {
                sequence: invocation.sequence,
                item_id: invocation.item_id,
            });
            self.tasks
                .spawn_blocking(move || Completion::from(invocation));
        }
    }
}

struct ExecutionPhase {
    effect: ToolEffect,
    pending: VecDeque<ToolInvocation>,
    running: usize,
    running_mutations: HashSet<PathBuf>,
}

impl ExecutionPhase {
    fn new(invocation: ToolInvocation) -> Self {
        Self {
            effect: invocation.effect,
            pending: VecDeque::from([invocation]),
            running: 0,
            running_mutations: HashSet::new(),
        }
    }
}

struct Completion {
    sequence: usize,
    item_id: ItemId,
    mutation_key: Option<PathBuf>,
    result: ToolResult,
}

impl From<ToolInvocation> for Completion {
    fn from(invocation: ToolInvocation) -> Self {
        let ToolInvocation {
            sequence,
            item_id,
            mutation_key,
            run,
            ..
        } = invocation;
        Self {
            sequence,
            item_id,
            mutation_key,
            result: catch_unwind(AssertUnwindSafe(run)).unwrap_or(Err(ToolFailure::Io)),
        }
    }
}

fn effect_for(arguments: &ToolArguments) -> ToolEffect {
    match arguments {
        ToolArguments::Read(_) => ToolEffect::Read,
        ToolArguments::Write(_) | ToolArguments::Edit(_) => ToolEffect::Mutation,
    }
}

fn execute_tool(arguments: ToolArguments, path: ResolvedPath) -> ToolResult {
    match arguments {
        ToolArguments::Read(arguments) => read_file(&arguments, &path),
        ToolArguments::Write(arguments) => write_file(&arguments, &path),
        ToolArguments::Edit(arguments) => edit_file(&arguments, &path),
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
            run: Box::new(run),
        }
    }

    #[test]
    fn scheduler_starts_with_no_pending_events() {
        let scheduler = Scheduler::new();

        assert!(scheduler.is_idle());
    }

    #[tokio::test]
    async fn lifecycle_events_retain_the_admitted_tool_item_id() {
        let mut scheduler = Scheduler::new();
        let invocation = invocation(3, ToolEffect::Read, None, || Ok("done".to_string()));
        let item_id = invocation.item_id;
        scheduler.admit(invocation);

        assert!(
            matches!(scheduler.next_event().await, Some(SchedulerEvent::Started { item_id: event_item_id, .. }) if event_item_id == item_id)
        );
        assert!(
            matches!(scheduler.next_event().await, Some(SchedulerEvent::Finished { item_id: event_item_id, .. }) if event_item_id == item_id)
        );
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
            scheduler.next_event().await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(matches!(
            scheduler.next_event().await,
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
            scheduler.next_event().await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        first_release.send(()).unwrap();
        assert!(matches!(
            scheduler.next_event().await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            scheduler.next_event().await,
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
            scheduler.next_event().await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        assert!(matches!(
            scheduler.next_event().await,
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

        let _ = scheduler.next_event().await;
        let _ = scheduler.next_event().await;
        second_release.send(()).unwrap();
        assert!(matches!(
            scheduler.next_event().await,
            Some(SchedulerEvent::Finished { sequence: 9, .. })
        ));
        first_release.send(()).unwrap();
        assert!(matches!(
            scheduler.next_event().await,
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
            scheduler.next_event().await,
            Some(SchedulerEvent::Started { sequence: 0, .. })
        ));
        read_release.send(()).unwrap();
        assert!(matches!(
            scheduler.next_event().await,
            Some(SchedulerEvent::Finished { sequence: 0, .. })
        ));
        assert!(matches!(
            scheduler.next_event().await,
            Some(SchedulerEvent::Started { sequence: 1, .. })
        ));
    }
}

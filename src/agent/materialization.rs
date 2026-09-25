use crate::agent::file_reference::{ParsedFileReference, parse_file_references};
use crate::agent::protocol::{FileReferenceFailure as ProtocolFailure, FileReferenceFailureReason};
use crate::agent::types::{ItemId, ToolItem, ToolItemStatus, TurnId, UserTurn};
use crate::config::ToolLimits;
use crate::tool::{
    ReadArguments, ToolInvocation, ToolOutput, ToolRegistry, ToolResult, ToolStatus,
};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MaterializationOutcome {
    Ready(Vec<ToolItem>),
    Rejected(Vec<ProtocolFailure>),
    Cancelled,
}

pub(crate) struct MaterializationUpdate {
    pub(crate) invocations: Vec<ToolInvocation>,
    pub(crate) outcome: Option<MaterializationOutcome>,
}

pub(crate) struct MaterializationCoordinator {
    turn_id: TurnId,
    processed_items: usize,
    next_sequence: usize,
    observed_paths: HashSet<String>,
    stored_paths: HashSet<String>,
    in_flight: HashMap<ItemId, PendingRead>,
    settled: Vec<SettledRead>,
    failures: Vec<OrderedFailure>,
    stored_output_bytes: usize,
    max_output_bytes: usize,
    cancelled: bool,
}

impl MaterializationCoordinator {
    pub(crate) fn new(turn_id: TurnId) -> Self {
        Self {
            turn_id,
            processed_items: 0,
            next_sequence: 0,
            observed_paths: HashSet::new(),
            stored_paths: HashSet::new(),
            in_flight: HashMap::new(),
            settled: Vec::new(),
            failures: Vec::new(),
            stored_output_bytes: 0,
            max_output_bytes: ToolLimits::default().materialization_output_bytes,
            cancelled: false,
        }
    }

    pub(crate) fn turn_id(&self) -> TurnId {
        self.turn_id
    }

    pub(crate) fn prepare(
        &mut self,
        turn: &UserTurn,
        registry: &ToolRegistry,
        limits: &ToolLimits,
    ) -> MaterializationUpdate {
        debug_assert_eq!(turn.id, self.turn_id);
        self.max_output_bytes = limits.materialization_output_bytes;
        let mut invocations = Vec::new();
        for item in turn.items.iter().skip(self.processed_items) {
            for parsed in parse_file_references(&item.text) {
                let sequence = self.next_sequence;
                self.next_sequence = self.next_sequence.saturating_add(1);
                match parsed {
                    ParsedFileReference::Failure(failure) => self.failures.push(OrderedFailure {
                        sequence,
                        failure: ProtocolFailure {
                            token: failure.token,
                            reason: FileReferenceFailureReason::InvalidPath,
                        },
                    }),
                    ParsedFileReference::Reference(reference) => {
                        if self.stored_paths.contains(&reference.normalized_path)
                            || !self
                                .observed_paths
                                .insert(reference.normalized_path.clone())
                        {
                            continue;
                        }
                        if self.observed_paths.len() > limits.calls_per_turn {
                            self.failures.push(OrderedFailure {
                                sequence,
                                failure: ProtocolFailure {
                                    token: reference.token,
                                    reason: FileReferenceFailureReason::CallLimitExceeded,
                                },
                            });
                            continue;
                        }
                        let mut arguments = ReadArguments::new(reference.path.clone());
                        arguments.limit = limits.read_lines as u64;
                        let input = match serde_json::to_string(&arguments) {
                            Ok(input) => input,
                            Err(_) => {
                                self.failures.push(OrderedFailure {
                                    sequence,
                                    failure: ProtocolFailure {
                                        token: reference.token,
                                        reason: FileReferenceFailureReason::ReadFailed,
                                    },
                                });
                                continue;
                            }
                        };
                        let item_id = Uuid::new_v4();
                        self.in_flight.insert(
                            item_id,
                            PendingRead {
                                sequence,
                                item_id,
                                token: reference.token,
                                normalized_path: reference.normalized_path,
                                input,
                            },
                        );
                        let value = serde_json::json!(arguments);
                        match registry.lookup("read", &value, "plan") {
                            Ok(tool) => invocations
                                .push(ToolInvocation::registered(sequence, item_id, tool, value)),
                            Err(_) => {
                                let pending = self.in_flight.remove(&item_id).unwrap();
                                self.failures.push(OrderedFailure {
                                    sequence,
                                    failure: ProtocolFailure {
                                        token: pending.token,
                                        reason: FileReferenceFailureReason::ReadFailed,
                                    },
                                });
                            }
                        }
                    }
                }
            }
        }
        self.processed_items = turn.items.len();
        let outcome = self.in_flight.is_empty().then(|| self.finish_batch());
        MaterializationUpdate {
            invocations,
            outcome,
        }
    }

    pub(crate) fn settle(
        &mut self,
        item_id: ItemId,
        result: ToolResult,
    ) -> Option<MaterializationOutcome> {
        let pending = self.in_flight.remove(&item_id)?;
        match result.status {
            ToolStatus::Completed => {
                if let Some(output) = result.output {
                    self.settled.push(SettledRead { pending, output });
                } else {
                    self.failures.push(OrderedFailure {
                        sequence: pending.sequence,
                        failure: ProtocolFailure {
                            token: pending.token,
                            reason: FileReferenceFailureReason::ReadFailed,
                        },
                    });
                }
            }
            ToolStatus::Cancelled | ToolStatus::Interrupted => self.cancelled = true,
            _ => self.failures.push(OrderedFailure {
                sequence: pending.sequence,
                failure: ProtocolFailure {
                    token: pending.token,
                    reason: failure_reason(result.code.as_deref().unwrap_or("")),
                },
            }),
        }
        self.in_flight.is_empty().then(|| self.finish_batch())
    }

    fn finish_batch(&mut self) -> MaterializationOutcome {
        if self.cancelled {
            self.settled.clear();
            self.failures.clear();
            return MaterializationOutcome::Cancelled;
        }

        self.settled.sort_by_key(|read| read.pending.sequence);
        let mut total_output_bytes = self.stored_output_bytes;
        let mut aggregate_failure_recorded = false;
        for read in &self.settled {
            total_output_bytes = total_output_bytes.saturating_add(read.output.text.len());
            if total_output_bytes > self.max_output_bytes && !aggregate_failure_recorded {
                self.failures.push(OrderedFailure {
                    sequence: read.pending.sequence,
                    failure: ProtocolFailure {
                        token: read.pending.token.clone(),
                        reason: FileReferenceFailureReason::AggregateLimitExceeded,
                    },
                });
                aggregate_failure_recorded = true;
            }
        }

        if !self.failures.is_empty() {
            self.settled.clear();
            self.failures.sort_by_key(|failure| failure.sequence);
            return MaterializationOutcome::Rejected(
                std::mem::take(&mut self.failures)
                    .into_iter()
                    .map(|failure| failure.failure)
                    .collect(),
            );
        }

        self.stored_output_bytes = total_output_bytes;
        let snapshots = std::mem::take(&mut self.settled)
            .into_iter()
            .map(|read| {
                self.stored_paths
                    .insert(read.pending.normalized_path.clone());
                ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: read.pending.item_id,
                    source_sha256: read.output.source_sha256.clone(),
                    provider_item_id: None,
                    call_id: Some(format!("call_miso_read_{}", read.pending.item_id.simple())),
                    name: "read".to_string(),
                    status: ToolItemStatus::Completed,
                    input: read.pending.input,
                    output: Some(crate::tool::ToolResult::from_execution(
                        Ok(read.output),
                        true,
                    )),
                }
            })
            .collect();
        MaterializationOutcome::Ready(snapshots)
    }
}

struct PendingRead {
    sequence: usize,
    item_id: ItemId,
    token: String,
    normalized_path: String,
    input: String,
}

struct SettledRead {
    pending: PendingRead,
    output: ToolOutput,
}

struct OrderedFailure {
    sequence: usize,
    failure: ProtocolFailure,
}

fn failure_reason(code: &str) -> FileReferenceFailureReason {
    match code {
        "outside_workspace" => FileReferenceFailureReason::OutsideWorkspace,
        "not_found" => FileReferenceFailureReason::MissingFile,
        "not_a_file" => FileReferenceFailureReason::NotAFile,
        "invalid_utf8" => FileReferenceFailureReason::InvalidUtf8,
        "too_large" => FileReferenceFailureReason::TooLarge,
        _ => FileReferenceFailureReason::ReadFailed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::FileReferenceFailureReason;
    use crate::agent::types::{ToolItemStatus, UserItem, UserTurn, UserTurnStatus};
    use crate::config::ToolLimits;
    use crate::tool::{Scheduler, SchedulerEvent, ToolFailure};
    use chrono::Utc;
    use std::collections::HashMap;
    use std::fs;
    use std::num::NonZeroUsize;
    use tempfile::tempdir;
    use uuid::Uuid;

    fn test_result(result: Result<ToolOutput, ToolFailure>) -> ToolResult {
        ToolResult::from_execution(result.map_err(Into::into), false)
    }

    fn user_turn(texts: &[&str]) -> UserTurn {
        let now = Utc::now();
        UserTurn {
            id: Uuid::new_v4(),
            started_at: now,
            ended_at: now,
            items: texts
                .iter()
                .map(|text| UserItem {
                    skill_request: None,
                    text: (*text).to_string(),
                })
                .collect(),
            tool_items: Vec::new(),
            status: UserTurnStatus::Materializing,
        }
    }

    fn limits(calls_per_turn: usize) -> ToolLimits {
        ToolLimits {
            calls_per_turn,
            ..ToolLimits::default()
        }
    }

    fn started_items(invocations: Vec<crate::tool::ToolInvocation>) -> HashMap<usize, Uuid> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let expected = invocations.len();
                let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::MAX);
                for invocation in invocations {
                    scheduler.admit_user_materialization(invocation);
                }
                let mut started = HashMap::new();
                while started.len() < expected {
                    let Some(event) = scheduler.next_event().await else {
                        break;
                    };
                    match event {
                        SchedulerEvent::Started {
                            sequence, item_id, ..
                        } => {
                            started.insert(sequence, item_id);
                        }
                        SchedulerEvent::Finished { .. } => break,
                        SchedulerEvent::Prepared { .. } | SchedulerEvent::Progress { .. } => {}
                    }
                }
                started
            })
    }

    fn one_started_item(invocations: Vec<crate::tool::ToolInvocation>) -> Uuid {
        let started = started_items(invocations);
        assert_eq!(started.len(), 1);
        *started.values().next().unwrap()
    }

    #[test]
    fn configured_preparation_uses_read_defaults_and_shared_output_budget() {
        let workspace = tempdir().unwrap();
        let limits = ToolLimits {
            read_lines: 1,
            materialization_output_bytes: 5,
            ..Default::default()
        };
        let mut registry = ToolRegistry::default();
        registry
            .register_all(crate::tool::file_tools(workspace.path(), &limits).unwrap())
            .unwrap();
        let turn = user_turn(&["@first @second"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);
        let update = coordinator.prepare(&turn, &registry, &limits);
        assert_eq!(update.invocations.len(), 2);
        let started = started_items(update.invocations);
        assert!(
            coordinator
                .in_flight
                .values()
                .all(|read| read.input.contains("\"limit\":1"))
        );
        assert!(
            coordinator
                .settle(started[&0], test_result(Ok("abc".into())))
                .is_none()
        );
        let outcome = coordinator
            .settle(started[&1], test_result(Ok("def".into())))
            .unwrap();
        assert!(matches!(outcome, MaterializationOutcome::Rejected(failures)
            if failures.len() == 1 && failures[0].reason == FileReferenceFailureReason::AggregateLimitExceeded));
    }

    #[test]
    fn prepare_without_references_succeeds_without_tool_items() {
        let workspace = tempdir().unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["hello"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);

        let update = coordinator.prepare(&turn, &resolver, &ToolLimits::default());

        assert_eq!(coordinator.turn_id(), turn.id);
        assert!(update.invocations.is_empty());
        assert_eq!(
            update.outcome,
            Some(MaterializationOutcome::Ready(Vec::new()))
        );
    }

    #[test]
    fn settled_reads_become_completed_snapshots_in_textual_order() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("first.txt"), "first").unwrap();
        fs::write(workspace.path().join("second.txt"), "second").unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["@first.txt @second.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);
        let update = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let started = started_items(update.invocations);

        assert!(
            coordinator
                .settle(
                    started[&1],
                    test_result(Ok("second output".to_string().into()))
                )
                .is_none()
        );
        let outcome = coordinator
            .settle(
                started[&0],
                test_result(Ok("first output".to_string().into())),
            )
            .unwrap();
        let MaterializationOutcome::Ready(snapshots) = outcome else {
            panic!("expected successful materialization");
        };

        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[0].output(), Some("first output"));
        assert_eq!(snapshots[1].output(), Some("second output"));
        assert_eq!(snapshots[0].status(), ToolItemStatus::Completed);
        assert_eq!(snapshots[0].provider_item_id(), None);
        assert_eq!(
            snapshots[0].input(),
            r#"{"path":"first.txt","offset":1,"limit":2000}"#
        );
        assert!(
            snapshots[0]
                .call_id()
                .is_some_and(|call_id| call_id.starts_with("call_miso_read_"))
        );
        assert_eq!(
            snapshots[0].call_id(),
            Some(format!("call_miso_read_{}", snapshots[0].id.simple()).as_str())
        );
    }

    #[tokio::test]
    async fn scheduled_invocation_uses_existing_bounded_read_behavior() {
        let workspace = tempdir().unwrap();
        fs::write(
            workspace.path().join("many.txt"),
            (0..2_001).map(|_| "x").collect::<Vec<_>>().join("\n"),
        )
        .unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["@many.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);
        let update = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::MAX);
        for invocation in update.invocations {
            scheduler.admit_user_materialization(invocation);
        }

        let Some(SchedulerEvent::Started { item_id, .. }) = (loop {
            let event = scheduler.next_event().await;
            if !matches!(event, Some(SchedulerEvent::Prepared { .. })) {
                break event;
            }
        }) else {
            panic!("expected read start");
        };
        assert!(scheduler.acknowledge_started(item_id));
        let Some(SchedulerEvent::Finished {
            item_id, result, ..
        }) = scheduler.next_event().await
        else {
            panic!("expected read result");
        };
        let outcome = coordinator.settle(item_id, result).unwrap();
        let MaterializationOutcome::Ready(snapshots) = outcome else {
            panic!("expected successful materialization");
        };

        assert!(
            snapshots[0]
                .output()
                .is_some_and(|output| output.ends_with("... [truncated; use offset 2001]"))
        );
    }

    #[test]
    fn prepare_deduplicates_stored_and_in_flight_paths_across_user_items() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("a.txt"), "a").unwrap();
        fs::write(workspace.path().join("b.txt"), "b").unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let mut turn = user_turn(&["@a.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);

        let first = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let first_id = one_started_item(first.invocations);
        turn.items.push(UserItem {
            skill_request: None,
            text: "@./a.txt @b.txt".to_string(),
        });
        let second = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let second_id = one_started_item(second.invocations);

        assert!(
            coordinator
                .settle(first_id, test_result(Ok("a".to_string().into())))
                .is_none()
        );
        let outcome = coordinator
            .settle(second_id, test_result(Ok("b".to_string().into())))
            .unwrap();
        let MaterializationOutcome::Ready(snapshots) = outcome else {
            panic!("expected successful materialization");
        };
        assert_eq!(
            snapshots
                .iter()
                .map(|snapshot| snapshot.output().unwrap())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );

        turn.items.push(UserItem {
            skill_request: None,
            text: "@a.txt".to_string(),
        });
        let duplicate = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        assert!(duplicate.invocations.is_empty());
        assert_eq!(
            duplicate.outcome,
            Some(MaterializationOutcome::Ready(Vec::new()))
        );

        let later = user_turn(&["@a.txt"]);
        let mut later_coordinator = MaterializationCoordinator::new(later.id);
        let reread = later_coordinator.prepare(&later, &resolver, &ToolLimits::default());
        assert_eq!(started_items(reread.invocations).len(), 1);
    }

    #[test]
    fn distinct_lexical_aliases_are_scheduled_independently() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("file.txt"), "contents").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("file.txt", workspace.path().join("alias.txt")).unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["@file.txt @alias.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);

        let update = coordinator.prepare(&turn, &resolver, &ToolLimits::default());

        assert_eq!(started_items(update.invocations).len(), 2);
    }

    #[test]
    fn rejection_collects_parser_and_read_failures_in_textual_order() {
        let workspace = tempdir().unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["@../bad @missing.txt @directory @bytes.bin"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);
        let update = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let started = started_items(update.invocations);

        assert!(
            coordinator
                .settle(started[&3], test_result(Err(ToolFailure::InvalidUtf8)))
                .is_none()
        );
        assert!(
            coordinator
                .settle(started[&1], test_result(Err(ToolFailure::NotFound)))
                .is_none()
        );
        let outcome = coordinator
            .settle(started[&2], test_result(Err(ToolFailure::NotAFile)))
            .unwrap();

        assert_eq!(
            outcome,
            MaterializationOutcome::Rejected(vec![
                crate::agent::protocol::FileReferenceFailure {
                    token: "@../bad".to_string(),
                    reason: FileReferenceFailureReason::InvalidPath,
                },
                crate::agent::protocol::FileReferenceFailure {
                    token: "@missing.txt".to_string(),
                    reason: FileReferenceFailureReason::MissingFile,
                },
                crate::agent::protocol::FileReferenceFailure {
                    token: "@directory".to_string(),
                    reason: FileReferenceFailureReason::NotAFile,
                },
                crate::agent::protocol::FileReferenceFailure {
                    token: "@bytes.bin".to_string(),
                    reason: FileReferenceFailureReason::InvalidUtf8,
                },
            ])
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn canonical_workspace_escape_is_rejected_before_gate_admission() {
        let workspace = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("escape")).unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["@escape/secret.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);

        let update = coordinator.prepare(&turn, &resolver, &ToolLimits::default());

        let mut scheduler = Scheduler::with_max_concurrency(NonZeroUsize::MAX);
        for invocation in update.invocations {
            scheduler.admit_user_materialization(invocation);
        }
        let Some(SchedulerEvent::Finished {
            item_id, result, ..
        }) = scheduler.next_event().await
        else {
            panic!("workspace escape must fail without reaching the gate");
        };
        assert_eq!(
            coordinator.settle(item_id, result),
            Some(MaterializationOutcome::Rejected(vec![
                crate::agent::protocol::FileReferenceFailure {
                    token: "@escape/secret.txt".to_string(),
                    reason: FileReferenceFailureReason::OutsideWorkspace,
                }
            ]))
        );
    }

    #[test]
    fn call_limit_rejects_excess_unique_paths_without_partial_snapshots() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("a.txt"), "a").unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["@a.txt @b.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);
        let update = coordinator.prepare(&turn, &resolver, &limits(1));
        let item_id = one_started_item(update.invocations);

        let outcome = coordinator
            .settle(
                item_id,
                test_result(Ok("secret contents".to_string().into())),
            )
            .unwrap();

        assert_eq!(
            outcome,
            MaterializationOutcome::Rejected(vec![crate::agent::protocol::FileReferenceFailure {
                token: "@b.txt".to_string(),
                reason: FileReferenceFailureReason::CallLimitExceeded,
            }])
        );
    }

    #[test]
    fn aggregate_limit_accepts_exact_limit_and_rejects_first_crossing_reference() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("a.txt"), "a").unwrap();
        fs::write(workspace.path().join("b.txt"), "b").unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let mut turn = user_turn(&["@a.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);
        let first = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let first_id = one_started_item(first.invocations);

        let first_outcome = coordinator
            .settle(first_id, test_result(Ok("x".repeat(256 * 1024).into())))
            .unwrap();
        assert!(matches!(first_outcome, MaterializationOutcome::Ready(_)));

        turn.items.push(UserItem {
            skill_request: None,
            text: "@b.txt".to_string(),
        });
        let second = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let second_id = one_started_item(second.invocations);
        let outcome = coordinator
            .settle(second_id, test_result(Ok("y".to_string().into())))
            .unwrap();

        assert_eq!(
            outcome,
            MaterializationOutcome::Rejected(vec![crate::agent::protocol::FileReferenceFailure {
                token: "@b.txt".to_string(),
                reason: FileReferenceFailureReason::AggregateLimitExceeded,
            }])
        );
    }

    #[test]
    fn cancellation_wins_over_other_failures_without_rejecting_the_turn() {
        let workspace = tempdir().unwrap();
        let resolver = crate::agent::projection::test_registry_at(workspace.path());
        let turn = user_turn(&["@missing.txt @cancelled.txt"]);
        let mut coordinator = MaterializationCoordinator::new(turn.id);
        let update = coordinator.prepare(&turn, &resolver, &ToolLimits::default());
        let started = started_items(update.invocations);

        assert!(
            coordinator
                .settle(started[&0], test_result(Err(ToolFailure::NotFound)))
                .is_none()
        );
        let outcome = coordinator
            .settle(started[&1], test_result(Err(ToolFailure::Cancelled)))
            .unwrap();

        assert_eq!(outcome, MaterializationOutcome::Cancelled);
    }
}

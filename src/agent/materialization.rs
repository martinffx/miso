use crate::agent::file_reference::{ParsedFileReference, parse_file_references_with_catalog};
use crate::agent::protocol::{PreparationFailure as ProtocolFailure, PreparationFailureReason};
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
    observed_calls: usize,
    stored_paths: HashSet<String>,
    in_flight: HashMap<ItemId, PendingLoad>,
    settled: Vec<SettledLoad>,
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
            observed_calls: 0,
            stored_paths: HashSet::new(),
            in_flight: HashMap::new(),
            settled: Vec::new(),
            failures: Vec::new(),
            stored_output_bytes: 0,
            max_output_bytes: ToolLimits::default().materialization_output_bytes.get(),
            cancelled: false,
        }
    }

    pub(crate) fn turn_id(&self) -> TurnId {
        self.turn_id
    }

    #[cfg(test)]
    pub(crate) fn prepare(
        &mut self,
        turn: &UserTurn,
        registry: &ToolRegistry,
        limits: &ToolLimits,
    ) -> MaterializationUpdate {
        self.prepare_with_catalog(turn, registry, limits, None)
    }

    pub(crate) fn prepare_with_catalog(
        &mut self,
        turn: &UserTurn,
        registry: &ToolRegistry,
        limits: &ToolLimits,
        catalog: Option<&crate::agent::definitions::AgentCatalog>,
    ) -> MaterializationUpdate {
        debug_assert_eq!(turn.id, self.turn_id);
        self.max_output_bytes = limits.materialization_output_bytes.get();
        let mut invocations = Vec::new();
        for item in turn.items.iter().skip(self.processed_items) {
            if let Some(request) = &item.skill_request {
                let sequence = self.next_sequence;
                self.next_sequence = self.next_sequence.saturating_add(1);
                self.observed_calls = self.observed_calls.saturating_add(1);
                let token = format!("/{}", request.name);
                if self.observed_calls > limits.calls_per_turn.get() {
                    self.failures.push(OrderedFailure {
                        sequence,
                        failure: ProtocolFailure {
                            token,
                            reason: PreparationFailureReason::CallLimitExceeded,
                        },
                    });
                } else {
                    let value = serde_json::json!(request);
                    let item_id = Uuid::new_v4();
                    match registry.lookup("skill", &value, "plan") {
                        Ok(tool) => {
                            self.in_flight.insert(
                                item_id,
                                PendingLoad {
                                    sequence,
                                    item_id,
                                    token,
                                    kind: PendingLoadKind::Skill,
                                    input: value.to_string(),
                                },
                            );
                            invocations
                                .push(ToolInvocation::registered(sequence, item_id, tool, value));
                        }
                        Err(_) => self.failures.push(OrderedFailure {
                            sequence,
                            failure: ProtocolFailure {
                                token,
                                reason: PreparationFailureReason::SkillLoadFailed,
                            },
                        }),
                    }
                }
            }
            for parsed in parse_file_references_with_catalog(&item.text, catalog) {
                let sequence = self.next_sequence;
                self.next_sequence = self.next_sequence.saturating_add(1);
                match parsed {
                    ParsedFileReference::Failure(failure) => self.failures.push(OrderedFailure {
                        sequence,
                        failure: ProtocolFailure {
                            token: failure.token,
                            reason: PreparationFailureReason::InvalidPath,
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
                        self.observed_calls = self.observed_calls.saturating_add(1);
                        if self.observed_calls > limits.calls_per_turn.get() {
                            self.failures.push(OrderedFailure {
                                sequence,
                                failure: ProtocolFailure {
                                    token: reference.token,
                                    reason: PreparationFailureReason::CallLimitExceeded,
                                },
                            });
                            continue;
                        }
                        let mut arguments = ReadArguments::new(reference.path.clone());
                        arguments.limit = limits.read_lines.get() as u64;
                        let input = match serde_json::to_string(&arguments) {
                            Ok(input) => input,
                            Err(_) => {
                                self.failures.push(OrderedFailure {
                                    sequence,
                                    failure: ProtocolFailure {
                                        token: reference.token,
                                        reason: PreparationFailureReason::ReadFailed,
                                    },
                                });
                                continue;
                            }
                        };
                        let item_id = Uuid::new_v4();
                        self.in_flight.insert(
                            item_id,
                            PendingLoad {
                                sequence,
                                item_id,
                                token: reference.token,
                                kind: PendingLoadKind::Read {
                                    normalized_path: reference.normalized_path,
                                },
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
                                        reason: PreparationFailureReason::ReadFailed,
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
                    self.settled.push(SettledLoad { pending, output });
                } else {
                    self.failures.push(OrderedFailure {
                        sequence: pending.sequence,
                        failure: ProtocolFailure {
                            token: pending.token,
                            reason: failure_reason(pending.kind.label(), ""),
                        },
                    });
                }
            }
            ToolStatus::Cancelled | ToolStatus::Interrupted => self.cancelled = true,
            _ => self.failures.push(OrderedFailure {
                sequence: pending.sequence,
                failure: ProtocolFailure {
                    token: pending.token,
                    reason: failure_reason(
                        pending.kind.label(),
                        result.code.as_deref().unwrap_or(""),
                    ),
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
                        reason: PreparationFailureReason::AggregateLimitExceeded,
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
                let label = read.pending.kind.label();
                if let PendingLoadKind::Read { normalized_path } = read.pending.kind {
                    self.stored_paths.insert(normalized_path);
                }
                ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: read.pending.item_id,
                    source_sha256: read.output.source_sha256.clone(),
                    provider_item_id: None,
                    call_id: Some(format!(
                        "call_miso_{}_{}",
                        label,
                        read.pending.item_id.simple()
                    )),
                    name: label.to_string(),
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

/// What a pending materialization load resolves to. A `/skill` invocation has
/// no path; a `@path` file read always resolved one when it was queued, so
/// carrying it on the `Read` variant removes the "is this a read and does it
/// have a path" pair of checks the loose `name` + `Option<normalized_path>`
/// representation needed at every use site.
enum PendingLoadKind {
    Skill,
    Read { normalized_path: String },
}

impl PendingLoadKind {
    fn label(&self) -> &'static str {
        match self {
            PendingLoadKind::Skill => "skill",
            PendingLoadKind::Read { .. } => "read",
        }
    }
}

struct PendingLoad {
    sequence: usize,
    item_id: ItemId,
    token: String,
    kind: PendingLoadKind,
    input: String,
}

struct SettledLoad {
    pending: PendingLoad,
    output: ToolOutput,
}

struct OrderedFailure {
    sequence: usize,
    failure: ProtocolFailure,
}

fn failure_reason(name: &str, code: &str) -> PreparationFailureReason {
    match code {
        "unknown_skill" => PreparationFailureReason::UnknownSkill,
        "invalid_skill" => PreparationFailureReason::InvalidSkill,
        "skill_invocation_disabled" => PreparationFailureReason::SkillInvocationDisabled,
        "outside_workspace" => PreparationFailureReason::OutsideWorkspace,
        "not_found" => PreparationFailureReason::MissingFile,
        "not_a_file" => PreparationFailureReason::NotAFile,
        "invalid_utf8" => PreparationFailureReason::InvalidUtf8,
        "too_large" => PreparationFailureReason::TooLarge,
        _ if name == "skill" => PreparationFailureReason::SkillLoadFailed,
        _ => PreparationFailureReason::ReadFailed,
    }
}

#[cfg(test)]
mod tests;

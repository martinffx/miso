//! Deciders for the Session-level fields and delegated results: delegation outcome, the
//! checklist, shell and MCP rules, the stored Model ID, Pending Restorations, and the delivery of a
//! child's result. Each reads the Session and returns the Session Events that make one change
//! durable; a change that alters nothing returns no events, so nothing publishes.
//!
//! Runtime settings are in-memory only and never events: the draft sets them beside the fold
//! (`SessionDraft::replace_settings`, `set_model`, `set_reasoning_effort`).

use std::sync::Arc;

use chrono::Utc;
use uuid::Uuid;

use super::decider::Decided;
use super::delegation::AlreadySettled;
use super::event::{ApplyError, SessionDraft, SessionEvent, SessionField, is_logged};
use super::{
    CallSettings, CallUsage, DelegatedResultTurn, Effort, ModelUsage, OpenError, ResultAttribution,
    ResultDeliveryState, RunOutcome, Session, SessionKind, SessionUsage, SessionValidationError,
    SettleError, Turn, TurnHeader, TurnId,
};
use crate::config::ModelId;
use crate::mcp_permissions::McpRule;
use crate::provider::types::{MicroUsd, TokenCounts};
use crate::shell_permissions::PermissionRule;
use crate::todo::TodoItem;

fn delegated_has_no_rules() -> ApplyError {
    ApplyError::Invalid(SessionValidationError::InvalidShellRules(
        "a delegated session reads its delegating session's rules".into(),
    ))
}

/// Records `outcome` on `kind`'s metadata. Forward-only: a settled child keeps its first outcome,
/// and a root has none to settle.
pub(super) fn settle_kind(kind: &mut SessionKind, outcome: RunOutcome) -> Result<(), SettleError> {
    match kind {
        SessionKind::Root { .. } => Err(SettleError::NotDelegated),
        SessionKind::Delegated(metadata) if metadata.is_settled() => Err(AlreadySettled.into()),
        SessionKind::Delegated(metadata) => Ok(Arc::make_mut(metadata).settle(outcome)?),
    }
}

/// Opens the next Assignment on `kind`'s metadata, counting usage from `usage`. Refused while one
/// is open, and on a root.
pub(super) fn open_kind(
    kind: &mut SessionKind,
    usage: SessionUsage,
    assistant_turns: usize,
) -> Result<(), OpenError> {
    match kind {
        SessionKind::Root { .. } => Err(OpenError::NotDelegated),
        SessionKind::Delegated(metadata) => {
            Arc::make_mut(metadata).open_next(usage, assistant_turns)
        }
    }
}

/// What `total` gained since `baseline`, both cumulative totals of one Session. `last_call` is
/// dropped: the delta has none. A cost flagged incomplete before the baseline was absorbed
/// already, so only a flag raised since counts. Each model's row follows the same rules, and one
/// that gained nothing is dropped.
fn usage_since(total: &SessionUsage, baseline: &SessionUsage) -> SessionUsage {
    SessionUsage {
        tokens: total.tokens.saturating_sub(baseline.tokens),
        cost: MicroUsd(total.cost.0.saturating_sub(baseline.cost.0)),
        cost_incomplete: total.cost_incomplete && !baseline.cost_incomplete,
        last_call: None,
        by_model: total
            .by_model
            .iter()
            .filter_map(|row| row_since(row, &baseline.by_model))
            .collect(),
    }
}

fn row_since(total: &ModelUsage, baseline: &imbl::Vector<ModelUsage>) -> Option<ModelUsage> {
    let Some(before) = baseline.iter().find(|row| row.model == total.model) else {
        return Some(total.clone());
    };
    let gained = ModelUsage {
        model: total.model.clone(),
        tokens: total.tokens.saturating_sub(before.tokens),
        cost: MicroUsd(total.cost.0.saturating_sub(before.cost.0)),
        cost_incomplete: total.cost_incomplete && !before.cost_incomplete,
    };
    (gained.tokens != TokenCounts::default()
        || gained.cost != MicroUsd::default()
        || gained.cost_incomplete)
        .then_some(gained)
}

impl Session {
    /// Session Usage plus what each running Subagent has spent in its open Assignment so far. A
    /// settled Assignment is already absorbed, so it adds nothing here.
    pub fn usage_with_running_subagents(&self) -> SessionUsage {
        let mut total = self.usage.clone();
        for (_, child) in self.live().children() {
            if let Some(usage) = child.open_assignment_usage() {
                total.absorb(usage);
            }
        }
        total
    }

    /// What this Session's open Assignment has spent: its usage less what it was when the
    /// Assignment began, which is the part its Delegating Session has not absorbed yet. `None`
    /// for a root, and for a settled Assignment, whose usage the Delegating Session already holds.
    pub fn open_assignment_usage(&self) -> Option<SessionUsage> {
        self.delegation()
            .filter(|delegation| !delegation.is_settled())?;
        self.assignment_usage()
    }

    /// `open_assignment_usage`, settled or not; `None` for a root.
    pub fn assignment_usage(&self) -> Option<SessionUsage> {
        let delegation = self.delegation()?;
        Some(usage_since(&self.usage, &delegation.start().usage))
    }
}

impl ApplyError {
    /// The message for a refused request: the session rule's own wording, without the framing
    /// that names the event.
    pub fn request_message(&self) -> String {
        match self {
            ApplyError::Invalid(error) => error.to_string(),
            other => other.to_string(),
        }
    }
}

impl Session {
    /// Records the terminal outcome of a delegated child run. Refused on a root and on a child
    /// that already settled.
    pub fn settle_delegation(&self, outcome: RunOutcome) -> Result<Decided<()>, SettleError> {
        // Settling a copy of the kind is the check; the event applies the same change.
        settle_kind(&mut self.kind.clone(), outcome.clone())?;
        Ok(Decided::new(
            (),
            vec![SessionEvent::SessionSet(SessionField::DelegationOutcome(
                outcome,
            ))],
        ))
    }

    /// Opens the Subagent's next Assignment. Refused while one is open, and on a root.
    pub fn open_assignment(&self) -> Result<Decided<()>, OpenError> {
        // Opening on a copy of the kind is the check; the event applies the same change.
        open_kind(
            &mut self.kind.clone(),
            self.usage.clone(),
            self.assistant_turn_count(),
        )?;
        Ok(Decided::new(
            (),
            vec![SessionEvent::SessionSet(SessionField::AssignmentOpened)],
        ))
    }

    /// Imports a settled Assignment's outcome once, only into its owner, as a Pending delegated
    /// result, absorbing the usage the child gained since that Assignment began. A result for the
    /// same Subagent and Assignment number is never imported twice. The value is whether a result
    /// was imported.
    pub fn import_child_result(&self, child: &Session) -> Decided<bool> {
        let Some(delegation) = child.delegation() else {
            return Decided::new(false, Vec::new());
        };
        let Some(outcome) = delegation.outcome() else {
            return Decided::new(false, Vec::new());
        };
        let start = delegation.start();
        if delegation.delegating_session_id != self.id
            || self.imported_outcome(child.id, start.number).is_some()
        {
            return Decided::new(false, Vec::new());
        }
        let mut events = vec![SessionEvent::TurnUpserted {
            after: self.logged_predecessor(None),
            turn: TurnHeader::DelegatedResult(DelegatedResultTurn {
                id: Uuid::new_v4(),
                delivered_at: Utc::now(),
                attribution: ResultAttribution {
                    child_session_id: child.id,
                    definition: delegation.definition.clone(),
                    color: delegation.color,
                    label: delegation.label.clone(),
                    assignment_number: start.number,
                    outcome: outcome.clone(),
                    delivery: ResultDeliveryState::Pending,
                },
            }),
        }];
        // In the same decision as the result turn, so they commit together and a replay or
        // recovery that finds the turn never absorbs the child's usage a second time.
        let gained = usage_since(child.usage(), &start.usage);
        if !gained.is_empty() {
            events.push(SessionEvent::UsageAbsorbed { usage: gained });
        }
        Decided::new(true, events)
    }

    /// Whether this Session holds the Delegated Result of one Assignment of Subagent `child`.
    pub fn holds_result(&self, child: Uuid, assignment: u32) -> bool {
        self.imported_outcome(child, assignment).is_some()
    }

    /// The outcome of the Delegated Result this Session holds for one Assignment of Subagent
    /// `child`.
    pub(super) fn imported_outcome(&self, child: Uuid, assignment: u32) -> Option<&RunOutcome> {
        self.turns
            .iter()
            .filter_map(|turn| turn.as_delegated_result())
            .find(|result| {
                result.attribution.child_session_id == child
                    && result.attribution.assignment_number == assignment
            })
            .map(|result| &result.attribution.outcome)
    }

    /// Selects every Pending result for the call that starts now. A result keeps its place,
    /// unless an Assistant Turn that never saw it follows it: an old log can hold one. Prompt order
    /// needs it behind that turn, so it moves there (a removal followed by an upsert).
    pub fn select_child_results(&self) -> Decided<()> {
        let last_assistant = self
            .turns
            .iter()
            .rposition(|turn| turn.as_assistant().is_some());
        let mut events = Vec::new();
        let mut moved = Vec::new();
        for (index, turn) in self.turns.iter().enumerate() {
            let Turn::DelegatedResult(result) = &**turn else {
                continue;
            };
            if result.attribution.delivery != ResultDeliveryState::Pending {
                continue;
            }
            let mut result = result.clone();
            result.attribution.delivery = ResultDeliveryState::Submitting;
            if last_assistant.is_some_and(|last| index < last) {
                events.push(SessionEvent::TurnRemoved { turn_id: result.id });
                moved.push(result);
            } else {
                events.push(SessionEvent::TurnUpserted {
                    after: self.logged_predecessor(Some(result.id)),
                    turn: TurnHeader::DelegatedResult(result),
                });
            }
        }
        // Each moved result goes behind that Assistant Turn, after the one moved before it.
        let mut previous = last_assistant.and_then(|last| {
            self.turns
                .iter()
                .take(last + 1)
                .rev()
                .find(|turn| is_logged(turn))
                .map(|turn| turn.id())
        });
        for result in moved {
            let after = previous.replace(result.id);
            events.push(SessionEvent::TurnUpserted {
                turn: TurnHeader::DelegatedResult(result),
                after,
            });
        }
        Decided::new((), events)
    }

    /// Marks every Submitting delegated result Accepted. The value is whether there were any.
    pub fn accept_child_results(&self) -> Decided<bool> {
        self.change_child_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Accepted,
        )
    }

    /// Returns every Submitting delegated result to Pending.
    pub fn revert_child_results(&self) -> Decided<bool> {
        self.change_child_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Pending,
        )
    }

    fn change_child_delivery(
        &self,
        from: ResultDeliveryState,
        to: ResultDeliveryState,
    ) -> Decided<bool> {
        let events: Vec<SessionEvent> = self
            .turns
            .iter()
            .filter_map(|turn| match &**turn {
                Turn::DelegatedResult(result) if result.attribution.delivery == from => {
                    let mut result = result.clone();
                    result.attribution.delivery = to;
                    Some(SessionEvent::TurnUpserted {
                        after: self.logged_predecessor(Some(result.id)),
                        turn: TurnHeader::DelegatedResult(result),
                    })
                }
                Turn::DelegatedResult(_)
                | Turn::User(_)
                | Turn::Assistant(_)
                | Turn::DelegatedMessage(_)
                | Turn::Summary(_) => None,
            })
            .collect();
        Decided::new(!events.is_empty(), events)
    }

    /// The durable half of a model change: a root records `model` as its stored Model ID. A
    /// Delegated Session stores none. The runtime half is the draft's `settings_mut`.
    pub fn set_model(&self, model: &ModelId) -> Decided<()> {
        let events = match &self.kind {
            SessionKind::Root { model: stored, .. } if stored.as_ref() != Some(model) => {
                vec![SessionEvent::SessionSet(SessionField::Model(Some(
                    model.clone(),
                )))]
            }
            SessionKind::Root { .. } | SessionKind::Delegated(_) => Vec::new(),
        };
        Decided::new((), events)
    }

    /// Turns Yolo Mode on or off, deciding nothing when it already is. Refused on a Delegated
    /// Session.
    pub fn set_yolo(&self, on: bool) -> Result<Decided<()>, ApplyError> {
        let SessionKind::Root { yolo, .. } = &self.kind else {
            return Err(ApplyError::NotRoot);
        };
        let events = if *yolo == on {
            Vec::new()
        } else {
            vec![SessionEvent::SessionSet(SessionField::Yolo(on))]
        };
        Ok(Decided::new((), events))
    }

    pub fn set_active_plan(&self, plan: Option<super::ActivePlan>) -> Decided<()> {
        let events = if self.active_plan == plan {
            Vec::new()
        } else {
            vec![SessionEvent::SessionSet(SessionField::ActivePlan(plan))]
        };
        Decided::new((), events)
    }

    /// Replaces the checklist wholesale, refusing an invalid one (blank or oversized content, too
    /// many items, more than one `in_progress`) and deciding nothing for it.
    pub fn replace_todos(&self, todos: Vec<TodoItem>) -> Result<Decided<()>, ApplyError> {
        super::super::todo::validate_todos(todos.iter())
            .map_err(SessionValidationError::InvalidTodos)?;
        let events = if self.todos.iter().eq(todos.iter()) {
            Vec::new()
        } else {
            vec![SessionEvent::SessionSet(SessionField::Todos(
                todos.into_iter().collect(),
            ))]
        };
        Ok(Decided::new((), events))
    }

    /// Records one Provider Call's usage in the Session's totals. Every call that reports usage
    /// is recorded, so this never decides nothing.
    pub fn record_usage(&self, model: &ModelId, usage: CallUsage) -> Decided<()> {
        let model = Some(model.clone());
        Decided::new((), vec![SessionEvent::UsageRecorded { usage, model }])
    }

    /// Adds shell rules, skipping ones already present. Refused on a Delegated Session, and when
    /// the result would exceed the bound.
    pub fn add_shell_rules(&self, rules: &[PermissionRule]) -> Result<Decided<()>, ApplyError> {
        let SessionKind::Root { shell, .. } = &self.kind else {
            return Err(delegated_has_no_rules());
        };
        let added = shell
            .with_added(rules)
            .map_err(|error| SessionValidationError::InvalidShellRules(error.to_string()))?;
        let events = if *shell == added {
            Vec::new()
        } else {
            vec![SessionEvent::SessionSet(SessionField::ShellRules(added))]
        };
        Ok(Decided::new((), events))
    }

    /// Removes exactly `rule`; the value is whether it was stored. Refused on a Delegated
    /// Session.
    pub fn remove_shell_rule(&self, rule: &PermissionRule) -> Result<Decided<bool>, ApplyError> {
        let SessionKind::Root { shell, .. } = &self.kind else {
            return Err(delegated_has_no_rules());
        };
        Ok(match shell.without(rule) {
            None => Decided::new(false, Vec::new()),
            Some(remaining) => Decided::new(
                true,
                vec![SessionEvent::SessionSet(SessionField::ShellRules(
                    remaining,
                ))],
            ),
        })
    }

    /// Adds MCP Rules, skipping ones already present. Refused on a Delegated Session, and when the
    /// result would exceed the bound.
    pub fn add_mcp_rules(&self, rules: &[McpRule]) -> Result<Decided<()>, ApplyError> {
        let SessionKind::Root { mcp, .. } = &self.kind else {
            return Err(ApplyError::NotRoot);
        };
        let added = mcp.with_added(rules).map_err(ApplyError::InvalidMcpRules)?;
        let events = if **mcp == added {
            Vec::new()
        } else {
            vec![SessionEvent::SessionSet(SessionField::McpRules(added))]
        };
        Ok(Decided::new((), events))
    }

    /// Removes exactly `rule`; the value is whether it was stored. Refused on a Delegated
    /// Session.
    pub fn remove_mcp_rule(&self, rule: &McpRule) -> Result<Decided<bool>, ApplyError> {
        let SessionKind::Root { mcp, .. } = &self.kind else {
            return Err(ApplyError::NotRoot);
        };
        Ok(match mcp.without(rule) {
            None => Decided::new(false, Vec::new()),
            Some(remaining) => Decided::new(
                true,
                vec![SessionEvent::SessionSet(SessionField::McpRules(remaining))],
            ),
        })
    }

    /// Sets auto-approval for this root Session, emitting nothing when already `enabled`. Refused
    /// on a Delegated Session.
    pub fn set_auto_approval(&self, enabled: bool) -> Result<Decided<()>, ApplyError> {
        let SessionKind::Root { auto_approval, .. } = &self.kind else {
            return Err(ApplyError::NotRoot);
        };
        let events = if *auto_approval == enabled {
            Vec::new()
        } else {
            vec![SessionEvent::SessionSet(SessionField::AutoApproval(
                enabled,
            ))]
        };
        Ok(Decided::new((), events))
    }

    /// Drops the Pending Restorations of `turn_ids`.
    pub fn acknowledge_restorations(&self, turn_ids: &[TurnId]) -> Decided<()> {
        let events = if self
            .intake
            .pending_restorations
            .iter()
            .any(|turn| turn_ids.contains(&turn.turn_id))
        {
            let mut remaining = self.intake.pending_restorations.clone();
            remaining.retain(|turn| !turn_ids.contains(&turn.turn_id));
            vec![SessionEvent::SessionSet(SessionField::Restorations(
                remaining,
            ))]
        } else {
            Vec::new()
        };
        Decided::new((), events)
    }
}

impl SessionDraft {
    /// Sets the runtime model and records it as the stored one.
    pub fn set_model(&mut self, model: ModelId) {
        let events = self.session().set_model(&model).events;
        self.settings_mut().model = model;
        self.apply(events)
            .expect("a root records its model; a delegated session records none");
    }

    /// Replaces the runtime settings and records their model as the stored one.
    pub fn replace_settings(&mut self, settings: CallSettings) {
        let model = settings.model.clone();
        *self.settings_mut() = settings;
        self.set_model(model);
    }

    /// Sets the reasoning effort, a runtime setting that is never logged.
    pub fn set_reasoning_effort(&mut self, effort: Option<Effort>) {
        self.settings_mut().reasoning_effort = effort;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, apply_decider,
    };

    fn delegated_session(parent: &Session) -> Session {
        Session::delegated(
            CallSettings::default(),
            DelegationMetadata::new(
                parent.id(),
                "spawn-1".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect".into(),
                },
                "Inspection".into(),
            ),
        )
    }

    #[test]
    fn set_auto_approval_on_root_emits_event_and_skips_unchanged() {
        let mut session = Session::with_settings(CallSettings::default());
        assert!(!session.auto_approval());
        assert!(session.set_auto_approval(false).unwrap().events.is_empty());

        let enabled = session.set_auto_approval(true).unwrap();
        assert_eq!(
            enabled.events,
            [SessionEvent::SessionSet(SessionField::AutoApproval(true))]
        );
        apply_decider(&mut session, |s| s.set_auto_approval(true)).unwrap();
        assert!(session.auto_approval());
        assert!(session.set_auto_approval(true).unwrap().events.is_empty());

        let disabled = session.set_auto_approval(false).unwrap();
        assert_eq!(
            disabled.events,
            [SessionEvent::SessionSet(SessionField::AutoApproval(false))]
        );
        apply_decider(&mut session, |s| s.set_auto_approval(false)).unwrap();
        assert!(!session.auto_approval());
    }

    #[test]
    fn set_auto_approval_on_delegated_is_refused_and_getter_is_false() {
        let root = Session::default();
        let child = delegated_session(&root);
        assert!(!child.auto_approval());
        assert!(matches!(
            child.set_auto_approval(true),
            Err(ApplyError::NotRoot)
        ));
        assert!(matches!(
            child.set_auto_approval(false),
            Err(ApplyError::NotRoot)
        ));
        assert!(matches!(
            child.update(&SessionEvent::SessionSet(SessionField::AutoApproval(true))),
            Err(ApplyError::NotRoot)
        ));
    }

    #[test]
    fn auto_approval_event_round_trips() {
        for enabled in [false, true] {
            let event = SessionEvent::SessionSet(SessionField::AutoApproval(enabled));
            let json = serde_json::to_string(&event).unwrap();
            let back: SessionEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(back, event);
        }
    }
}

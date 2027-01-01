//! The mappings between a followed Session and the Protocol's own types: a Feed's updates as
//! `Update`s and back, the live state as the Live Changes that rebuild it, and a Snapshot built
//! from a Session. Pure, so the Server and anything that stands in for it share them.

use super::message::{ChildSnapshot, ListedSubagent, Snapshot, Update};
use miso_core::session_log::Seq;
use miso_core::session_log::SessionUpdate;
use miso_core::types::event::LiveDelta;
use miso_core::types::{LiveChange, LiveState, Session, TurnOutput};
use std::sync::Arc;
use uuid::Uuid;

impl From<SessionUpdate> for Update {
    fn from(update: SessionUpdate) -> Self {
        match update {
            SessionUpdate::Committed(lines) => Self::Committed { lines },
            SessionUpdate::Delta { after_seq, delta } => Self::Delta { after_seq, delta },
            SessionUpdate::Live { after_seq, change } => Self::Live { after_seq, change },
        }
    }
}

/// An `Update` that is not a Feed's: it says the Client cannot follow, not what changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfollowable {
    /// The root's log was deleted or the root stopped, or a turnless root with no log took a
    /// change no line carries (its followers are told to attach again).
    Closed,
    /// The Client fell behind.
    Lagged,
}

impl TryFrom<Update> for SessionUpdate {
    type Error = Unfollowable;

    fn try_from(update: Update) -> Result<Self, Unfollowable> {
        match update {
            Update::Committed { lines } => Ok(Self::Committed(lines)),
            Update::Delta { after_seq, delta } => Ok(Self::Delta { after_seq, delta }),
            Update::Live { after_seq, change } => Ok(Self::Live { after_seq, change }),
            Update::Closed => Err(Unfollowable::Closed),
            Update::Lagged => Err(Unfollowable::Lagged),
        }
    }
}

impl Snapshot {
    /// `session` as of `seq` with its live state as Live Changes, and the `subagents` it lists.
    pub fn of(seq: Seq, session: Session, subagents: Vec<ListedSubagent>) -> Self {
        Self {
            seq,
            live: live_changes(session.live(), true),
            context_breakdown: session.live().context_breakdown().cloned(),
            mcp: session.live().mcp().cloned(),
            project_servers: session.live().project_servers().cloned(),
            sandbox: None,
            provider_pause: session.live().provider_pause(),
            session,
            subagents,
        }
    }
}

impl ChildSnapshot {
    /// A child `session` as of `seq`, with the Live Changes of `live`: its own, or for a finished
    /// child the root copy's. Config is the root's alone, so none is carried.
    pub fn of(session_id: Uuid, seq: Seq, session: Session, live: &LiveState) -> Self {
        Self {
            session_id,
            seq,
            session,
            live: live_changes(live, false),
            provider_pause: live.provider_pause(),
            context_breakdown: live.context_breakdown().cloned(),
        }
    }
}

/// The live state a snapshot's Session lacks, as the Live Changes that rebuild it. Config is the
/// root's alone, and each child travels in its own `ChildSnapshot`. MCP state, Provider Pause and
/// Context Breakdown have separate fields so older Clients can read this list.
fn live_changes(live: &LiveState, root: bool) -> Vec<LiveChange> {
    let mut changes = Vec::new();
    if !live.external_permissions().is_empty() {
        changes.push(LiveChange::ExternalPermissions(Arc::clone(
            live.external_permissions(),
        )));
    }
    if let Some(capabilities) = live.runtime_capabilities() {
        changes.push(LiveChange::RuntimeCapabilities(Some(Arc::clone(
            capabilities,
        ))));
    }
    if !live.mode().is_empty() {
        changes.push(LiveChange::Mode(live.mode().to_owned()));
    }
    if let Some(config) = live.config().filter(|_| root) {
        changes.push(LiveChange::Config(Arc::clone(config)));
    }
    if let Some(error) = live.error() {
        changes.push(LiveChange::Error(Some((**error).clone())));
    }
    if let Some(submission_id) = live.preparation_submission() {
        changes.push(LiveChange::PreparationFailed {
            submission_id,
            failures: live.preparation_failures().into_iter().collect(),
        });
    }
    if *live.turn_output() != TurnOutput::default() {
        changes.push(LiveChange::TurnOutput(*live.turn_output()));
    }
    changes
}

/// Each running tool's latest progress, as the deltas that follow the snapshot at `seq`.
pub fn progress(session: &Session, seq: Seq) -> Vec<Update> {
    session
        .live()
        .tool_progress()
        .iter()
        .map(|(item_id, progress)| Update::Delta {
            after_seq: seq,
            delta: LiveDelta::ToolProgress {
                item_id: *item_id,
                progress: (**progress).clone(),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::load_subagents;
    use chrono::Utc;
    use miso_core::provider::types::{PauseReason, ProviderPause};
    use miso_core::session_log::LogLine;
    use miso_core::types::event::{SessionEvent, SessionField};
    use uuid::Uuid;

    fn updates() -> Vec<SessionUpdate> {
        let line = LogLine {
            seq: 3,
            at: Utc::now(),
            request_id: None,
            event: SessionEvent::SessionSet(SessionField::Todos(Default::default())),
            end: true,
        };
        vec![
            SessionUpdate::Committed(vec![line]),
            SessionUpdate::Delta {
                after_seq: 3,
                delta: LiveDelta::TextChunk {
                    item_id: Uuid::new_v4(),
                    text: "hi".into(),
                },
            },
            SessionUpdate::Live {
                after_seq: 3,
                change: LiveChange::Mode("plan".into()),
            },
        ]
    }

    #[test]
    fn a_session_update_survives_the_wire_encoding_and_back() {
        for update in updates() {
            let sent = format!("{update:?}");

            let back = SessionUpdate::try_from(Update::from(update)).expect("a feed's update");

            assert_eq!(format!("{back:?}"), sent);
        }
    }

    #[test]
    fn closed_and_lagged_are_not_session_updates() {
        assert_eq!(
            SessionUpdate::try_from(Update::Closed).unwrap_err(),
            Unfollowable::Closed
        );
        assert_eq!(
            SessionUpdate::try_from(Update::Lagged).unwrap_err(),
            Unfollowable::Lagged
        );
    }

    #[test]
    fn a_snapshot_carries_the_live_state_as_live_changes() {
        let session = Session::default().apply_live(&LiveChange::Mode("plan".into()));

        let snapshot = Snapshot::of(5, session, Vec::new());

        assert_eq!(snapshot.seq, 5);
        assert!(matches!(snapshot.live.as_slice(), [LiveChange::Mode(mode)] if mode == "plan"));
    }

    #[test]
    fn a_late_snapshot_matches_live_context_and_keeps_a_settled_childs_breakdown() {
        use crate::Replicas;
        use miso_core::test_support::child_with_outcome;
        use miso_core::types::{
            ContextBreakdown, ContextFill, ContextItem, ContextKind, RunOutcome,
        };

        let report = |used| {
            LiveChange::ContextBreakdown(Some(Arc::new(ContextBreakdown {
                model: "openai/gpt-test".parse().unwrap(),
                fill: ContextFill {
                    used,
                    window: Some(200),
                },
                items: vec![ContextItem {
                    kind: ContextKind::Other,
                    tokens: used,
                }],
            })))
        };
        let root = Session::default();
        let running = child_with_outcome(&root, "running", None);
        let old = serde_json::to_value(Snapshot::of(
            7,
            root.clone(),
            vec![ListedSubagent::of(&running).expect("a Subagent")],
        ))
        .unwrap();
        assert!(old.get("context_breakdown").is_none());
        let unreported = ChildSnapshot::of(running.id(), 3, running.clone(), running.live());
        let old_child = serde_json::to_value(&unreported).unwrap();
        assert!(old_child.get("context_breakdown").is_none());
        let mut early = Replicas::new(serde_json::from_value(old).unwrap());
        let update = |after_seq, used| Update::Live {
            after_seq,
            change: report(used),
        };
        load_subagents(&mut early, [unreported]);
        early.apply(root.id(), update(7, 42)).unwrap();
        early.apply(running.id(), update(3, 23)).unwrap();
        let root = early.root();
        let running = early.subagents().next().unwrap().session;
        let settled = child_with_outcome(
            root,
            "finished",
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        )
        .apply_live(&report(17));
        // A settled child's durable Session comes from the log. Only the root's copy has details.
        let stored: miso_core::types::RawSession =
            serde_json::from_value(serde_json::to_value(&settled).unwrap()).unwrap();
        let replayed = Session::try_from(stored).unwrap();
        assert!(replayed.live().context_breakdown().is_none());
        let listed = vec![
            ListedSubagent::of(running).expect("a Subagent"),
            ListedSubagent::of(&settled).expect("a Subagent"),
        ];
        let loaded = vec![
            ChildSnapshot::of(running.id(), 3, running.clone(), running.live()),
            ChildSnapshot::of(settled.id(), 5, replayed, settled.live()),
        ];
        let wire = serde_json::to_value(Snapshot::of(7, root.clone(), listed)).unwrap();
        assert_eq!(wire["live"], serde_json::json!([]));
        for child in &loaded {
            let child = serde_json::to_value(child).unwrap();
            assert_eq!(child["live"], serde_json::json!([]));
        }
        let mut late = Replicas::new(serde_json::from_value(wire).unwrap());
        load_subagents(&mut late, loaded);
        assert_eq!(
            late.root().live().context_breakdown(),
            root.live().context_breakdown()
        );
        assert_eq!(
            late.subagents()
                .map(|copy| copy.session.live().context_breakdown())
                .collect::<Vec<_>>(),
            [
                running.live().context_breakdown(),
                settled.live().context_breakdown()
            ],
        );
    }

    fn mcp_state() -> Arc<miso_core::types::McpState> {
        use miso_core::config::McpProblem;
        use miso_core::types::{McpServerState, McpState, McpStatus};
        Arc::new(McpState {
            servers: vec![McpServerState::new(
                "docs",
                McpStatus::Failed("could not be started".into()),
            )],
            problems: vec![McpProblem {
                label: "bad".into(),
                reason: "why".into(),
            }],
        })
    }

    #[test]
    fn a_snapshot_carries_the_mcp_state_in_a_field_of_its_own_and_a_replica_rebuilds_it() {
        let state = mcp_state();
        let session = Session::default().apply_live(&LiveChange::Mcp(state.clone()));

        let snapshot = Snapshot::of(5, session, Vec::new());

        assert!(
            snapshot.live.is_empty(),
            "a peer that reads `live` meets no new variant"
        );
        let wire = serde_json::to_string(&snapshot).unwrap();
        let received: Snapshot = serde_json::from_str(&wire).unwrap();
        let rebuilt = Session::default().apply_live(&LiveChange::Mcp(received.mcp.unwrap()));
        assert_eq!(rebuilt.live().mcp(), Some(&state));
    }

    #[test]
    fn a_snapshot_with_no_mcp_state_leaves_the_field_out_and_one_without_it_decodes() {
        let held = Session::default().apply_live(&LiveChange::Mcp(mcp_state()));
        let mut wire = serde_json::to_value(Snapshot::of(5, held, Vec::new())).unwrap();
        assert!(wire.get("mcp").is_some());
        let mut bare =
            serde_json::to_value(Snapshot::of(5, Session::default(), Vec::new())).unwrap();
        assert!(bare.get("mcp").is_none());

        // What an older Daemon sent, and what a peer that ignores the field would read.
        wire.as_object_mut().unwrap().remove("mcp");
        for json in [wire, std::mem::take(&mut bare)] {
            let decoded: Snapshot = serde_json::from_value(json).unwrap();
            assert!(decoded.mcp.is_none());
        }
    }

    fn paused() -> (ProviderPause, Session) {
        let pause = ProviderPause {
            reason: PauseReason::Overloaded,
            retry_at: Utc::now(),
        };
        let change = LiveChange::ProviderPause(Some(pause));
        (pause, Session::default().apply_live(&change))
    }

    #[test]
    fn a_snapshot_carries_the_wait_in_a_field_of_its_own() {
        let (pause, session) = paused();
        let child = ChildSnapshot::of(Uuid::new_v4(), 2, Session::default(), session.live());

        let snapshot = Snapshot::of(5, session, Vec::new());

        assert!(
            snapshot.live.is_empty() && child.live.is_empty(),
            "a peer that reads `live` meets no new variant"
        );
        let wire = serde_json::to_string(&snapshot).unwrap();
        let received: Snapshot = serde_json::from_str(&wire).unwrap();
        assert_eq!(received.provider_pause, Some(pause));
        let child: ChildSnapshot =
            serde_json::from_str(&serde_json::to_string(&child).unwrap()).unwrap();
        assert_eq!(child.provider_pause, Some(pause));
    }

    #[test]
    fn a_snapshot_with_no_wait_leaves_the_field_out_and_one_without_it_decodes() {
        let child = ChildSnapshot::of(Uuid::new_v4(), 2, Session::default(), &Default::default());

        let wire = serde_json::to_value(Snapshot::of(5, Session::default(), Vec::new())).unwrap();

        assert!(wire.get("provider_pause").is_none());
        let child = serde_json::to_value(&child).unwrap();
        assert!(child.get("provider_pause").is_none());
        let decoded: Snapshot = serde_json::from_value(wire).unwrap();
        assert_eq!(decoded.provider_pause, None);
        let decoded: ChildSnapshot = serde_json::from_value(child).unwrap();
        assert_eq!(decoded.provider_pause, None);
    }

    #[test]
    fn a_snapshot_lists_its_subagents_without_their_sessions() {
        use miso_core::types::{RunOutcome, SessionUsage};

        let root = Session::default();
        use crate::protocol::ListedState;
        let listed = ListedSubagent {
            session_id: Uuid::new_v4(),
            definition: "general".into(),
            label: "Inspection".into(),
            color: None,
            assignment_number: 2,
            state: ListedState::Running {
                usage: SessionUsage::default(),
            },
        };

        let wire = serde_json::to_value(Snapshot::of(5, root, vec![listed])).unwrap();

        assert!(wire.get("children").is_none(), "{wire}");
        let subagents = wire["subagents"].as_array().unwrap();
        assert_eq!(subagents.len(), 1);
        assert!(subagents[0].get("session").is_none(), "{wire}");
        assert_eq!(subagents[0]["assignment_number"], 2);
        assert!(subagents[0]["state"]["Running"].is_object(), "{wire}");
        let ended = ListedSubagent {
            session_id: Uuid::new_v4(),
            definition: "general".into(),
            label: "Inspection".into(),
            color: None,
            assignment_number: 0,
            state: ListedState::Ended {
                outcome: RunOutcome::Completed {
                    response: "done".into(),
                },
            },
        };
        let wire = serde_json::to_value(Snapshot::of(5, Session::default(), vec![ended])).unwrap();
        assert!(wire["subagents"][0]["state"]["Ended"].is_object(), "{wire}");
    }

    #[test]
    fn a_snapshot_restores_the_turn_output_tally() {
        let turn_id = Uuid::new_v4();
        let streaming = Session::default()
            .stream(&LiveDelta::AssistantTurnStarted {
                turn_id,
                started_at: Utc::now(),
            })
            .unwrap()
            .stream(&LiveDelta::TextChunk {
                item_id: Uuid::new_v4(),
                text: "twelve bytes".into(),
            })
            .unwrap();

        let snapshot = Snapshot::of(5, streaming.clone(), Vec::new());
        let rebuilt = snapshot
            .live
            .iter()
            .fold(Session::default(), |held, change| held.apply_live(change));

        assert_eq!(rebuilt.live().turn_output().tokens_for(turn_id), Some(3));
        assert_eq!(rebuilt.live().turn_output(), streaming.live().turn_output());
        assert!(
            Snapshot::of(5, Session::default(), Vec::new())
                .live
                .is_empty()
        );
    }

    #[test]
    fn a_snapshot_carries_a_tally_that_has_no_turn() {
        use miso_core::provider::types::TokenCounts;
        use miso_core::types::event::SessionEvent;
        use miso_core::types::{CallCost, CallUsage, ContextFill};
        let usage = CallUsage {
            tokens: TokenCounts {
                output: 7,
                ..Default::default()
            },
            cost: CallCost::Unknown,
            context: ContextFill {
                used: 1,
                window: None,
            },
        };
        let held = Session::default()
            .update(&SessionEvent::UsageRecorded { usage, model: None })
            .unwrap();
        assert_eq!(
            held.live().turn_output().tokens_for(uuid::Uuid::new_v4()),
            None
        );

        let rebuilt = Snapshot::of(5, held.clone(), Vec::new())
            .live
            .iter()
            .fold(Session::default(), |held, change| held.apply_live(change));

        assert_ne!(*rebuilt.live().turn_output(), TurnOutput::default());
        assert_eq!(rebuilt.live().turn_output(), held.live().turn_output());
    }
}

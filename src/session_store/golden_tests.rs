//! Golden-fixture round-trip tests for on-disk `SessionRecord` JSON.
//!
//! These fixtures capture real on-disk shapes as they exist today, on this
//! branch. They are the safety net for the Phase 3b raw-mirror changes
//! (`ToolResult` outcome enum, `AssistantTurn.ended_at`, `ToolItem`
//! origin/lifecycle, and derived `SessionRecord.id`): each of those changes
//! must keep these fixtures loading and round-tripping without loss.
//!
//! A fixture is loaded, deserialized into `SessionRecord`, and re-serialized;
//! the result is compared *structurally* (`serde_json::Value` equality)
//! against the original file so that insignificant whitespace/formatting
//! differences never cause a false failure, while a dropped, renamed, or
//! retyped field does. Key order is deliberately not checked here: `serde_json`
//! objects in this comparison are order-insensitive maps.
//!
//! Key order is now pinned by the exact string comparison in
//! `pinned_serialization_tests`: `ToolResult`, `ToolItem` and `AssistantTurn`
//! serialize through hand-written borrowed views, and that test compares
//! `serde_json::to_string` output against strings captured from the previous
//! `into = "Raw*"` implementation.

use super::*;
use crate::agent::types::{
    AgentColor, AssignmentProvenance, Item, ResultDeliveryState, RunOutcome, SessionKind,
    ToolItemStatus, ToolRecordFormat, Turn, TurnStatus, UserTurnStatus,
};

const MINIMAL_ROOT_SESSION: &str = include_str!("fixtures/minimal_root_session.json");
const ROOT_SESSION_WITH_TURNS: &str = include_str!("fixtures/root_session_with_turns.json");
const DELEGATED_CHILD_SESSION: &str = include_str!("fixtures/delegated_child_session.json");
const LEGACY_USER_TURN_WITHOUT_TOOL_ITEMS: &str =
    include_str!("fixtures/legacy_user_turn_without_tool_items.json");

/// Loads a fixture, deserializes it into `SessionRecord`, and asserts that
/// re-serializing produces the exact same JSON structure (proving a lossless
/// round trip). Returns the deserialized record for field-level assertions.
fn assert_round_trips(fixture: &str) -> SessionRecord {
    let original: serde_json::Value =
        serde_json::from_str(fixture).expect("fixture must be valid JSON");
    let record: SessionRecord =
        serde_json::from_str(fixture).expect("fixture must deserialize into SessionRecord");
    let reserialized =
        serde_json::to_value(&record).expect("SessionRecord must re-serialize to JSON");
    assert_eq!(
        reserialized, original,
        "round trip must be lossless: re-serialized SessionRecord differs from the fixture"
    );
    record
}

#[test]
fn minimal_root_session_round_trips() {
    let record = assert_round_trips(MINIMAL_ROOT_SESSION);

    assert_eq!(record.id(), record.session.id());
    assert_eq!(record.branch, None);
    assert!(matches!(record.session.kind(), SessionKind::Root));
    assert!(record.session.turns().is_empty());
    assert!(record.session.todos().is_empty());
    assert!(record.session.pending_restorations().is_empty());
}

#[test]
fn root_session_with_turns_round_trips() {
    let record = assert_round_trips(ROOT_SESSION_WITH_TURNS);

    assert!(matches!(record.session.kind(), SessionKind::Root));
    assert_eq!(
        record.branch.as_deref(),
        Some("refactor/type-driven-simplification")
    );
    assert_eq!(record.session.todos().len(), 2);
    assert_eq!(record.session.pending_restorations().len(), 1);

    let turns = record.session.turns();
    assert_eq!(turns.len(), 5);

    // Turn 0: a completed (Done) user turn with UserContext-origin tool
    // items (call_id set, provider_item_id absent) — the "read"/"skill"
    // shapes `ToolItem`'s origin enum (miso-0ff.22) must keep distinguishing
    // from provider-correlated items.
    let Turn::User(user) = &turns[0] else {
        panic!("turn 0 must be a user turn");
    };
    assert_eq!(user.status(), UserTurnStatus::Done);
    assert_eq!(user.tool_items().len(), 2);
    let read = &user.tool_items()[0];
    assert_eq!(read.name(), "read");
    assert_eq!(read.status(), ToolItemStatus::Completed);
    assert_eq!(read.call_id(), Some("call_read_user"));
    assert_eq!(read.provider_item_id(), None);
    assert_eq!(read.result().unwrap().model_content(), "file contents");
    let skill = &user.tool_items()[1];
    assert_eq!(skill.name(), "skill");
    assert_eq!(skill.call_id(), Some("call_skill_user"));

    // Turn 1: a Streaming assistant turn (ended_at: null) with an open,
    // Running provider tool item — the exact shape `AssistantTurn.ended_at`
    // (miso-0ff.21) must keep encoding without a status/ended_at mismatch.
    let Turn::Assistant(streaming) = &turns[1] else {
        panic!("turn 1 must be an assistant turn");
    };
    assert_eq!(streaming.status(), TurnStatus::Streaming);
    assert_eq!(streaming.ended_at(), None);
    assert_eq!(streaming.items().len(), 6);
    assert!(matches!(streaming.items()[0], Item::Response(_)));
    assert!(matches!(streaming.items()[1], Item::Reasoning(_)));
    let Item::Tool(running_shell) = &streaming.items()[2] else {
        panic!("expected a running shell tool item");
    };
    assert_eq!(running_shell.status(), ToolItemStatus::Running);
    assert_eq!(running_shell.provider_item_id(), Some("fc_shell_running"));
    assert_eq!(running_shell.call_id(), Some("call_shell_running"));
    assert!(running_shell.result().is_none());

    // The three non-terminal, non-Running statuses `root_session_with_turns`
    // didn't previously cover (Pending/AwaitingApproval/Approved) — the
    // actual wire-format safety net for the `ToolItemLifecycle` fold
    // (miso-0ff.27), since that's the part of the shape the swap touches.
    let Item::Tool(pending_shell) = &streaming.items()[3] else {
        panic!("expected a pending shell tool item");
    };
    assert_eq!(pending_shell.status(), ToolItemStatus::Pending);
    assert_eq!(pending_shell.provider_item_id(), Some("fc_shell_pending"));
    assert_eq!(pending_shell.call_id(), Some("call_shell_pending"));
    assert!(pending_shell.result().is_none());

    let Item::Tool(awaiting_approval_shell) = &streaming.items()[4] else {
        panic!("expected an awaiting-approval shell tool item");
    };
    assert_eq!(
        awaiting_approval_shell.status(),
        ToolItemStatus::AwaitingApproval
    );
    assert_eq!(
        awaiting_approval_shell.provider_item_id(),
        Some("fc_shell_awaiting_approval")
    );
    assert_eq!(
        awaiting_approval_shell.call_id(),
        Some("call_shell_awaiting_approval")
    );
    assert!(awaiting_approval_shell.approval().is_some());
    assert!(awaiting_approval_shell.result().is_none());

    let Item::Tool(approved_shell) = &streaming.items()[5] else {
        panic!("expected an approved shell tool item");
    };
    assert_eq!(approved_shell.status(), ToolItemStatus::Approved);
    assert_eq!(approved_shell.provider_item_id(), Some("fc_shell_approved"));
    assert_eq!(approved_shell.call_id(), Some("call_shell_approved"));
    assert!(approved_shell.approval().is_some());
    assert!(approved_shell.result().is_none());

    // Turn 2: a Finalized assistant turn (ended_at set) with five completed
    // provider-correlated tool items covering shell/read/write/edit/skill —
    // exactly the ToolKind set the plan calls out, each Completed via
    // `ToolResult`'s output variant (miso-0ff.20).
    let Turn::Assistant(finalized) = &turns[2] else {
        panic!("turn 2 must be an assistant turn");
    };
    assert_eq!(finalized.status(), TurnStatus::Finalized);
    assert!(finalized.ended_at().is_some());
    let tool_names: Vec<&str> = finalized
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::Tool(tool) => Some(tool.name()),
            Item::Response(_) | Item::Reasoning(_) => None,
        })
        .collect();
    assert_eq!(tool_names, vec!["shell", "read", "write", "edit", "skill"]);
    for item in finalized.items() {
        if let Item::Tool(tool) = item {
            assert_eq!(tool.status(), ToolItemStatus::Completed);
            assert_eq!(tool.format, ToolRecordFormat::V1);
            assert!(tool.result().is_some());
        }
    }

    // Turn 3: an Interrupted assistant turn whose tool items cover every
    // terminal `ToolResult`/`ToolStatus` variant this fixture is meant to
    // pin down for miso-0ff.20, plus a Legacy-origin item (neither
    // provider_item_id nor call_id set) for miso-0ff.22.
    let Turn::Assistant(interrupted) = &turns[3] else {
        panic!("turn 3 must be an assistant turn");
    };
    assert_eq!(interrupted.status(), TurnStatus::Interrupted);
    assert!(interrupted.ended_at().is_some());
    let statuses: Vec<ToolItemStatus> = interrupted
        .items()
        .iter()
        .map(|item| match item {
            Item::Tool(tool) => tool.status(),
            Item::Response(_) | Item::Reasoning(_) => panic!("expected only tool items"),
        })
        .collect();
    assert_eq!(
        statuses,
        vec![
            ToolItemStatus::Failed,
            ToolItemStatus::Denied,
            ToolItemStatus::Interrupted,
            ToolItemStatus::Cancelled,
        ]
    );
    let Item::Tool(legacy) = &interrupted.items()[3] else {
        panic!("expected the legacy tool item last");
    };
    assert_eq!(legacy.provider_item_id(), None);
    assert_eq!(legacy.call_id(), None);

    // Turn 4: a DelegatedResult turn, never root assistant speech.
    let Turn::DelegatedResult(delegated) = &turns[4] else {
        panic!("turn 4 must be a delegated-result turn");
    };
    let attribution = delegated.attribution();
    assert_eq!(
        attribution.child_session_id.to_string(),
        "00000000-0000-0000-0000-0000000003e7"
    );
    assert_eq!(attribution.definition, "reviewer");
    assert_eq!(attribution.color, Some(AgentColor::Blue));
    assert_eq!(attribution.delivery, ResultDeliveryState::Accepted);
    assert!(matches!(
        &attribution.outcome,
        RunOutcome::Failed { error, incomplete_response }
            if error == "compile error" && incomplete_response == "Got partway through the review"
    ));
}

#[test]
fn delegated_child_session_round_trips() {
    let record = assert_round_trips(DELEGATED_CHILD_SESSION);

    let delegation = record
        .session
        .delegation()
        .expect("record must be a delegated child session");
    assert_eq!(
        delegation.delegating_session_id.to_string(),
        "00000000-0000-0000-0000-000000000384"
    );
    assert_eq!(delegation.spawn_tool_call_id, "spawn_call_1");
    assert_eq!(delegation.definition, "investigator");
    assert_eq!(delegation.color, Some(AgentColor::Purple));
    assert_eq!(
        delegation.assignment.provenance,
        AssignmentProvenance::DelegatingAssistant
    );
    assert_eq!(
        delegation.assignment.text,
        "Investigate the flaky sort test"
    );
    assert_eq!(delegation.label, "Investigator");

    // A terminal outcome: this is the shape the parent's `import_child_result`
    // reads to build a `DelegatedResultTurn`.
    assert!(matches!(
        delegation.outcome(),
        Some(RunOutcome::Completed { response })
            if response == "Investigation complete: no issues found"
    ));

    assert_eq!(record.session.turns().len(), 2);
}

#[test]
fn legacy_user_turn_without_tool_items_deserializes_with_empty_tool_items() {
    // This fixture is deliberately NOT run through `assert_round_trips`
    // structural-equality: re-serializing fills in the now-required
    // `tool_items: []` key that the legacy file omits, so the round trip is
    // lossless in meaning (an empty list either way) but not byte-for-byte
    // identical in the JSON `Value` sense. The `#[serde(default)]` on
    // `UserTurn.tool_items` is exactly the backward-compat gap this fixture
    // pins down.
    let record: SessionRecord = serde_json::from_str(LEGACY_USER_TURN_WITHOUT_TOOL_ITEMS)
        .expect("legacy record without tool_items must still deserialize");

    assert!(matches!(record.session.kind(), SessionKind::Root));
    assert_eq!(record.session.turns().len(), 1);
    let Turn::User(user) = &record.session.turns()[0] else {
        panic!("expected a user turn");
    };
    assert_eq!(user.status(), UserTurnStatus::Done);
    assert!(user.tool_items().is_empty());
    assert_eq!(user.text(), "hello from before tool_items existed");

    // Re-serializing and reloading must still be internally consistent, even
    // though the bytes differ from the legacy file (it now carries an
    // explicit empty `tool_items` array).
    let rehydrated: SessionRecord =
        serde_json::from_str(&serde_json::to_string(&record).unwrap()).unwrap();
    assert_eq!(rehydrated, record);
}

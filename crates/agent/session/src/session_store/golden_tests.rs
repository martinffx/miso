//! Golden-fixture round-trip tests for on-disk `StoredSession` JSON.
//!
//! These fixtures capture the `miso-session-v5` on-disk shape: every state the
//! derived `Serialize`/`Deserialize` on the domain types can produce. They
//! are generated from real serialized values and reviewed by eye; a change to
//! the shape must regenerate them and bump the format marker.
//!
//! A fixture is loaded, deserialized into `StoredSession`, and re-serialized;
//! the result is compared *structurally* (`serde_json::Value` equality)
//! against the original file so that insignificant whitespace/formatting
//! differences never cause a false failure, while a dropped, renamed, or
//! retyped field does. Key order is deliberately not checked here: `serde_json`
//! objects in this comparison are order-insensitive maps.

use super::*;
use miso_core::types::{
    AgentColor, AssignmentProvenance, Item, ResultDeliveryState, RunOutcome, SessionKind,
    ToolItemStatus, Turn, TurnStatus, UserTurnStatus,
};

const MINIMAL_ROOT_SESSION: &str = include_str!("fixtures/minimal_root_session.json");
const ROOT_SESSION_WITH_TURNS: &str = include_str!("fixtures/root_session_with_turns.json");
const DELEGATED_CHILD_SESSION: &str = include_str!("fixtures/delegated_child_session.json");
const ROOT_SESSION_WITH_SHELL_RULES: &str =
    include_str!("fixtures/root_session_with_shell_rules.json");
const ROOT_SESSION_WITH_MODEL: &str = include_str!("fixtures/root_session_with_model.json");
const ROOT_SESSION_WITH_USAGE: &str = include_str!("fixtures/root_session_with_usage.json");
const ROOT_SESSION_WITH_YOLO: &str = include_str!("fixtures/root_session_with_yolo.json");
const ROOT_SESSION_WITH_MCP_RULES: &str = include_str!("fixtures/root_session_with_mcp_rules.json");

/// Loads a fixture, deserializes it into `StoredSession`, and asserts that
/// re-serializing produces the exact same JSON structure (proving a lossless
/// round trip). Returns the deserialized record for field-level assertions.
fn assert_round_trips(fixture: &str) -> StoredSession {
    let original: serde_json::Value =
        serde_json::from_str(fixture).expect("fixture must be valid JSON");
    let record: StoredSession =
        serde_json::from_str(fixture).expect("fixture must deserialize into StoredSession");
    let reserialized =
        serde_json::to_value(&record).expect("StoredSession must re-serialize to JSON");
    assert_eq!(
        reserialized, original,
        "round trip must be lossless: re-serialized StoredSession differs from the fixture"
    );
    record
}

#[test]
fn minimal_root_session_round_trips() {
    let record = assert_round_trips(MINIMAL_ROOT_SESSION);

    assert_eq!(record.id(), record.session.id());
    assert_eq!(record.branch, None);
    assert!(matches!(record.session.kind(), SessionKind::Root { .. }));
    assert!(record.session.turns().is_empty());
    assert!(record.session.todos().is_empty());
    assert!(record.session.pending_restorations().is_empty());
}

#[test]
fn root_session_with_turns_round_trips() {
    let record = assert_round_trips(ROOT_SESSION_WITH_TURNS);

    assert!(matches!(record.session.kind(), SessionKind::Root { .. }));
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
    let Turn::User(user) = &*turns[0] else {
        panic!("turn 0 must be a user turn");
    };
    assert_eq!(user.status(), UserTurnStatus::Done);
    assert_eq!(user.tool_items().len(), 2);
    let read = &user.tool_items()[0];
    assert_eq!(read.name(), "read");
    assert_eq!(read.status(), ToolItemStatus::Completed);
    assert_eq!(read.call_id(), "call_read_user");
    assert_eq!(read.provider_item_id(), None);
    assert_eq!(read.result().unwrap().model_content(), "file contents");
    let skill = &user.tool_items()[1];
    assert_eq!(skill.name(), "skill");
    assert_eq!(skill.call_id(), "call_skill_user");

    // Turn 1: a Streaming assistant turn (ended_at: null) with an open,
    // Running provider tool item — the exact shape `AssistantTurn.ended_at`
    // (miso-0ff.21) must keep encoding without a status/ended_at mismatch.
    let Turn::Assistant(streaming) = &*turns[1] else {
        panic!("turn 1 must be an assistant turn");
    };
    assert_eq!(streaming.status(), TurnStatus::Streaming);
    assert_eq!(streaming.ended_at(), None);
    assert_eq!(streaming.items().len(), 11);
    assert!(matches!(*streaming.items()[0], Item::Response(_)));
    assert!(matches!(*streaming.items()[1], Item::Reasoning(_)));
    let Item::Tool(running_shell) = &*streaming.items()[2] else {
        panic!("expected a running shell tool item");
    };
    assert_eq!(running_shell.status(), ToolItemStatus::Running);
    assert_eq!(running_shell.provider_item_id(), Some("fc_shell_running"));
    assert_eq!(running_shell.call_id(), "call_shell_running");
    assert!(running_shell.result().is_none());

    // The three non-terminal, non-Running statuses `root_session_with_turns`
    // didn't previously cover (Pending/AwaitingApproval/Approved) — the
    // actual wire-format safety net for the `ToolItemLifecycle` fold
    // (miso-0ff.27), since that's the part of the shape the swap touches.
    let Item::Tool(pending_shell) = &*streaming.items()[3] else {
        panic!("expected a pending shell tool item");
    };
    assert_eq!(pending_shell.status(), ToolItemStatus::Pending);
    assert_eq!(pending_shell.provider_item_id(), Some("fc_shell_pending"));
    assert_eq!(pending_shell.call_id(), "call_shell_pending");
    assert!(pending_shell.result().is_none());

    let Item::Tool(awaiting_approval_shell) = &*streaming.items()[4] else {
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
        "call_shell_awaiting_approval"
    );
    assert!(awaiting_approval_shell.approval().is_some());
    assert!(awaiting_approval_shell.result().is_none());

    let Item::Tool(approved_shell) = &*streaming.items()[5] else {
        panic!("expected an approved shell tool item");
    };
    assert_eq!(approved_shell.status(), ToolItemStatus::Approved);
    assert_eq!(approved_shell.provider_item_id(), Some("fc_shell_approved"));
    assert_eq!(approved_shell.call_id(), "call_shell_approved");
    assert!(approved_shell.approval().is_some());
    assert!(approved_shell.result().is_none());

    // The remaining open shapes: a prepared ungated call, a call approved by the user with a
    // note (waiting for a slot, then running), and a running call that needed no approval.
    // The note's wire shape is pinned by the lossless round trip above.
    let open: Vec<_> = streaming.items().iter().skip(6).take(4).collect();
    let statuses: Vec<ToolItemStatus> = open
        .iter()
        .map(|item| match &***item {
            Item::Tool(tool) => tool.status(),
            Item::External(_) | Item::Response(_) | Item::Reasoning(_) => {
                panic!("expected only tool items")
            }
        })
        .collect();
    assert_eq!(
        statuses,
        vec![
            ToolItemStatus::Pending,
            ToolItemStatus::Approved,
            ToolItemStatus::Running,
            ToolItemStatus::Running,
        ]
    );
    let tools: Vec<_> = open
        .iter()
        .map(|item| match &***item {
            Item::Tool(tool) => tool,
            Item::External(_) | Item::Response(_) | Item::Reasoning(_) => unreachable!(),
        })
        .collect();
    assert_eq!(
        tools[0].canonical_arguments(),
        Some(&serde_json::json!({"command": "git status"}))
    );
    assert!(tools[0].approval().is_none());
    assert!(tools[1].approval().is_some());
    assert_eq!(
        tools[2].canonical_arguments(),
        Some(&serde_json::json!({"command": "git diff"}))
    );
    assert!(tools[2].approval().is_none());
    assert!(tools[3].approval().is_some());

    // Turn 2: a Finalized assistant turn (ended_at set) with five completed
    // provider-correlated tool items covering shell/read/write/edit/skill —
    // exactly the ToolKind set the plan calls out, each Completed via
    // `ToolResult`'s output variant (miso-0ff.20).
    let Turn::Assistant(finalized) = &*turns[2] else {
        panic!("turn 2 must be an assistant turn");
    };
    assert_eq!(finalized.status(), TurnStatus::Finalized);
    assert!(finalized.ended_at().is_some());
    let tool_names: Vec<&str> = finalized
        .items()
        .iter()
        .filter_map(|item| match &**item {
            Item::Tool(tool) => Some(tool.name()),
            Item::External(_) | Item::Response(_) | Item::Reasoning(_) => None,
        })
        .collect();
    assert_eq!(
        tool_names,
        vec!["shell", "read", "write", "edit", "skill", "question"]
    );
    for item in finalized.items() {
        if let Item::Tool(tool) = &**item {
            assert_eq!(tool.status(), ToolItemStatus::Completed);
            assert!(tool.result().is_some());
        }
    }

    // Turn 3: an Interrupted assistant turn whose tool items cover every
    // terminal `ToolResult`/`ToolStatus` variant this fixture is meant to
    // pin down for miso-0ff.20.
    let Turn::Assistant(interrupted) = &*turns[3] else {
        panic!("turn 3 must be an assistant turn");
    };
    assert_eq!(interrupted.status(), TurnStatus::Interrupted);
    assert!(interrupted.ended_at().is_some());
    let statuses: Vec<ToolItemStatus> = interrupted
        .items()
        .iter()
        .map(|item| match &**item {
            Item::Tool(tool) => tool.status(),
            Item::External(_) | Item::Response(_) | Item::Reasoning(_) => {
                panic!("expected only tool items")
            }
        })
        .collect();
    assert_eq!(
        statuses,
        vec![
            ToolItemStatus::Failed,
            ToolItemStatus::Denied,
            ToolItemStatus::Interrupted,
            ToolItemStatus::Cancelled,
            ToolItemStatus::Cancelled,
            ToolItemStatus::Interrupted,
        ]
    );
    let Item::Tool(cancelled) = &*interrupted.items()[3] else {
        panic!("expected the cancelled tool item last");
    };
    assert_eq!(cancelled.provider_item_id(), Some("fc_shell_cancelled"));
    assert_eq!(cancelled.call_id(), "call_shell_cancelled");

    // A call cancelled while it still waited for a decision keeps the prompt it was gated on
    // (`Clearance::Unanswered`), unlike one cancelled before it was prepared.
    let Item::Tool(unanswered) = &*interrupted.items()[4] else {
        panic!("expected the call cancelled while waiting");
    };
    assert_eq!(unanswered.provider_item_id(), Some("fc_shell_unanswered"));
    assert_eq!(unanswered.status(), ToolItemStatus::Cancelled);
    assert!(unanswered.approval().is_some());
    assert!(cancelled.approval().is_none());

    // The question lifecycles: a call waiting for the user (open turn), one the user answered
    // and one an interrupt withdrew. A question is never prepared, run or approved.
    let Item::Tool(withdrawn) = &*interrupted.items()[5] else {
        panic!("expected the withdrawn question last");
    };
    assert_eq!(withdrawn.name(), "question");
    assert_eq!(withdrawn.status(), ToolItemStatus::Interrupted);
    // A question never ran, so a withdrawal has no partial output.
    assert_eq!(withdrawn.output(), None);
    let Item::Tool(asked) = &*streaming.items()[10] else {
        panic!("expected the waiting question last in the streaming turn");
    };
    assert_eq!(asked.status(), ToolItemStatus::Running);
    assert!(asked.result().is_none());
    assert!(asked.question_request().is_some());
    let Turn::Assistant(finalized_turn) = &*turns[2] else {
        panic!("turn 2 must be an assistant turn");
    };
    let Item::Tool(answered) = &**finalized_turn.items().last().unwrap() else {
        panic!("expected the answered question last");
    };
    assert_eq!(answered.status(), ToolItemStatus::Completed);
    assert_eq!(
        answered.result().unwrap().output().unwrap().data.as_deref(),
        Some(&serde_json::json!({"outcome":"declined"}))
    );

    // Turn 4: a DelegatedResult turn, never root assistant speech.
    let Turn::DelegatedResult(delegated) = &*turns[4] else {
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

/// Adding `permissions` to `Session` is additive: a record that never had rules omits the field
/// entirely, so every fixture written before it round-trips unchanged and loads with no rules.
#[test]
fn existing_golden_fixtures_still_round_trip() {
    for fixture in [
        MINIMAL_ROOT_SESSION,
        ROOT_SESSION_WITH_TURNS,
        DELEGATED_CHILD_SESSION,
    ] {
        let record = assert_round_trips(fixture);
        assert!(record.session.shell_rules().is_empty());
        let json = serde_json::to_value(&record).expect("serializes");
        assert!(json["session"].get("permissions").is_none());
        assert_eq!(json["format"], "miso-session-v5");
    }
}

#[test]
fn root_session_with_shell_rules_round_trips() {
    let record = assert_round_trips(ROOT_SESSION_WITH_SHELL_RULES);

    assert!(matches!(record.session.kind(), SessionKind::Root { .. }));
    let rules: Vec<String> = record
        .session
        .shell_rules()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(rules, ["cargo test *", "npm run *", "make"]);
}

#[test]
fn root_session_with_yolo_round_trips() {
    let record = assert_round_trips(ROOT_SESSION_WITH_YOLO);
    assert!(record.session.yolo());
}

/// `yolo` is additive: a record that never had it loads with yolo off and writes no key.
#[test]
fn a_root_session_without_yolo_loads_off_and_writes_no_key() {
    let record = assert_round_trips(ROOT_SESSION_WITH_SHELL_RULES);
    assert!(!record.session.yolo());
    let json = serde_json::to_value(&record).expect("serializes");
    assert!(json["session"]["kind"]["Root"].get("yolo").is_none());
}

#[test]
fn a_log_with_a_yolo_event_replays_with_yolo_on() {
    use crate::session_store::log::{LogLine, replay};
    use miso_core::types::event::{SessionEvent, SessionField};

    let record: StoredSession = serde_json::from_str(MINIMAL_ROOT_SESSION).unwrap();
    let line = |seq, event| LogLine {
        seq,
        at: record.created_at,
        request_id: None,
        event,
        end: true,
    };
    let created = SessionEvent::Created {
        id: record.session.id(),
        kind: record.session.kind().clone(),
        origin: crate::session_store::test_origin(),
        branch: None,
        created_at: record.created_at,
        session: Box::new(record.session.clone()),
    };
    let lines = [
        line(1, created),
        line(2, SessionEvent::SessionSet(SessionField::Yolo(true))),
    ];

    let session = replay(&lines).unwrap().unwrap();
    assert!(session.yolo());
}

#[test]
fn root_session_with_mcp_rules_round_trips() {
    let record = assert_round_trips(ROOT_SESSION_WITH_MCP_RULES);
    let rules: Vec<String> = record
        .session
        .mcp_rules()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(rules, ["context7/*", "github/get_issue"]);
}

/// `mcp` is additive: a record that never had MCP rules loads with none and writes no key.
#[test]
fn existing_fixtures_load_with_no_mcp_rules_and_write_no_mcp_key() {
    for fixture in [
        MINIMAL_ROOT_SESSION,
        ROOT_SESSION_WITH_TURNS,
        ROOT_SESSION_WITH_SHELL_RULES,
        ROOT_SESSION_WITH_YOLO,
    ] {
        let record = assert_round_trips(fixture);
        assert!(record.session.mcp_rules().is_empty());
        let json = serde_json::to_value(&record).expect("serializes");
        assert!(json["session"]["kind"]["Root"].get("mcp").is_none());
    }
}

#[test]
fn a_log_with_an_mcp_rules_event_replays_with_the_rules() {
    use crate::session_store::log::{LogLine, replay};
    use miso_core::mcp_permissions::McpRules;
    use miso_core::types::event::{SessionEvent, SessionField};

    let record: StoredSession = serde_json::from_str(MINIMAL_ROOT_SESSION).unwrap();
    let line = |seq, event| LogLine {
        seq,
        at: record.created_at,
        request_id: None,
        event,
        end: true,
    };
    let created = SessionEvent::Created {
        id: record.session.id(),
        kind: record.session.kind().clone(),
        origin: crate::session_store::test_origin(),
        branch: None,
        created_at: record.created_at,
        session: Box::new(record.session.clone()),
    };
    let rules = McpRules::lenient(vec!["docs/*".into(), "github/get_issue".into()]);
    let lines = [
        line(1, created),
        line(2, SessionEvent::SessionSet(SessionField::McpRules(rules))),
    ];

    let session = replay(&lines).unwrap().unwrap();
    let texts: Vec<String> = session
        .mcp_rules()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(texts, ["docs/*", "github/get_issue"]);
}

#[test]
fn a_stored_model_naming_any_provider_loads() {
    let fixture =
        ROOT_SESSION_WITH_MODEL.replace("openrouter/moonshotai/kimi-k3", "bedrock/opus-5.5");
    let record: StoredSession =
        serde_json::from_str(&fixture).expect("an unknown provider must not fail the record");

    let SessionKind::Root { model, .. } = record.session.kind() else {
        panic!("fixture is a root session");
    };
    assert_eq!(
        model.as_ref().map(ToString::to_string).as_deref(),
        Some("bedrock/opus-5.5")
    );
}

#[test]
fn root_session_with_model_round_trips() {
    let record = assert_round_trips(ROOT_SESSION_WITH_MODEL);

    let SessionKind::Root { model, .. } = record.session.kind() else {
        panic!("fixture is a root session");
    };
    assert_eq!(
        model.as_ref().map(ToString::to_string).as_deref(),
        Some("openrouter/moonshotai/kimi-k3")
    );
    let Turn::Assistant(assistant) = &*record.session.turns()[1] else {
        panic!("turn 1 must be an assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items()[0] else {
        panic!("item 0 must be a reasoning item");
    };
    assert_eq!(
        reasoning.provider_profile().map(|p| p.as_str()),
        Some("openai")
    );
}

/// A v4 session whose completed reasoning item carries a legacy `openai` spelling in its provider
/// tag, loaded with `openai/gpt-6.2-sol` active, reads the tag as `openai` and replays it.
fn v4_session_with_legacy_reasoning_tag(tag: &str) -> Session {
    let mut value: serde_json::Value = serde_json::from_str(ROOT_SESSION_WITH_MODEL).unwrap();
    value["format"] = serde_json::json!("miso-session-v4");
    value.as_object_mut().unwrap().remove("origin");
    value["session"]["kind"]["Root"]["model"] = serde_json::json!("openai/gpt-6.2-sol");
    value["session"]["turns"][1]["Assistant"]["items"][0]["Reasoning"]["provider"] =
        serde_json::json!(tag);
    let record: StoredSession = serde_json::from_value(value).unwrap();
    let mut session = record.session;
    miso_core::types::apply_settings(
        &mut session,
        miso_core::types::CallSettings::with_model("openai/gpt-6.2-sol".parse().unwrap()),
    );
    session
}

fn assert_legacy_reasoning_tag_loads_as_openai_and_replays(tag: &str) {
    let session = v4_session_with_legacy_reasoning_tag(tag);
    let summary = session
        .turns()
        .iter()
        .find_map(|turn| turn.as_assistant())
        .and_then(|assistant| {
            assistant.items().iter().find_map(|item| match &**item {
                Item::Reasoning(reasoning) => Some(reasoning.clone()),
                Item::External(_) | Item::Response(_) | Item::Tool(_) => None,
            })
        })
        .expect("a reasoning item");
    assert_eq!(
        summary.provider_profile().map(|provider| provider.as_str()),
        Some("openai"),
        "a legacy provider spelling in a v4 reason tag reads as openai"
    );
    let summaries: Vec<String> = miso_core::projection::prompt_turns_for_pending_call(&session)
        .into_iter()
        .filter_map(|turn| match turn {
            miso_core::projection::PromptTurn::Reasoning { summaries, .. } => {
                Some(summaries.concat())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        summaries,
        ["Considering the comparator"],
        "the completed reasoning item is part of the next prompt"
    );
}

#[test]
fn v4_reasoning_tagged_openai_api_key_reads_as_openai_and_replays() {
    assert_legacy_reasoning_tag_loads_as_openai_and_replays("openai_api_key");
}

#[test]
fn v4_reasoning_tagged_openai_oauth_reads_as_openai_and_replays() {
    assert_legacy_reasoning_tag_loads_as_openai_and_replays("openai_oauth");
}

#[test]
fn a_log_with_a_reasoning_tag_naming_an_unknown_provider_loads() {
    let mut record: serde_json::Value = serde_json::from_str(ROOT_SESSION_WITH_MODEL).unwrap();
    record["session"]["turns"][1]["Assistant"]["items"][0]["Reasoning"]["provider"] =
        serde_json::json!("acme");
    let line = serde_json::json!({
        "seq": 1,
        "at": record["created_at"],
        "event": {
            "type": "Created",
            "id": record["session"]["id"],
            "kind": record["session"]["kind"],
            "origin": record["origin"],
            "branch": record["branch"],
            "created_at": record["created_at"],
            "session": record["session"],
        },
        "end": true,
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, format!("{line}\n")).unwrap();

    let session = crate::session_store::log::replay_log(&path)
        .expect("a log naming an unknown provider must load")
        .expect("the log holds a session");

    let durable = serde_json::to_value(&session).unwrap();
    assert_eq!(
        durable["turns"][1]["Assistant"]["items"][0]["Reasoning"]["provider"],
        "acme"
    );
    let replayed = miso_core::projection::prompt_turns_for_pending_call(&session)
        .into_iter()
        .filter(|turn| matches!(turn, miso_core::projection::PromptTurn::Reasoning { .. }))
        .count();
    assert_eq!(
        replayed, 0,
        "reasoning tagged with another provider is not replayed"
    );
}

#[test]
fn root_session_with_usage_round_trips() {
    let record = assert_round_trips(ROOT_SESSION_WITH_USAGE);

    let usage = record.session.usage();
    assert_eq!(usage.cost, miso_core::provider::types::MicroUsd(31_200));
    assert!(usage.cost_incomplete);
    assert_eq!(
        usage.last_call,
        Some(miso_core::types::ContextFill {
            used: 12_900,
            window: Some(400_000)
        })
    );
}

#[test]
fn a_stored_plan_is_optional_and_a_note_that_no_longer_parses_is_dropped() {
    let record: serde_json::Value = serde_json::from_str(ROOT_SESSION_WITH_MODEL).unwrap();
    let replayed = |plan: Option<serde_json::Value>| {
        let mut session = record["session"].clone();
        if let Some(plan) = plan {
            session["turns"][0]["User"]["items"][0]["plan"] = plan;
        }
        let line = serde_json::json!({
            "seq": 1,
            "at": record["created_at"],
            "event": {
                "type": "Created",
                "id": session["id"],
                "kind": session["kind"],
                "origin": record["origin"],
                "branch": record["branch"],
                "created_at": record["created_at"],
                "session": session,
            },
            "end": true,
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(&path, format!("{line}\n")).unwrap();
        let session = crate::session_store::log::replay_log(&path)
            .expect("the log must load")
            .expect("the log holds a session");
        let user = session.turns()[0].as_user().expect("a user turn first");
        user.items()[0].plan().cloned()
    };

    assert_eq!(replayed(None), None);
    let plan = serde_json::json!({"path": "/p.md", "markdown": "# P", "note": "  "});
    let loaded = replayed(Some(plan)).expect("the plan is kept");
    assert_eq!((loaded.markdown.as_str(), loaded.note), ("# P", None));
}

//! Pins the exact serialized string (field names, key order, skipped and
//! explicit-null fields) of `ToolResult`, `ToolItem` and `AssistantTurn`.
//!
//! These types serialize through hand-written borrowed views rather than
//! `#[serde(into = ...)]`, so this string comparison is what guards the
//! on-disk bytes. The expected strings were captured from the previous
//! `into = "Raw*"` implementation.

use crate::agent::types::{
    AssistantTurn, AssistantTurnStatus, Item, ResponseItem, ToolItem, ToolItemLifecycle,
    ToolItemOrigin, ToolItemStatus, ToolRecordFormat, TurnStatus,
};
use crate::tool::{ToolApproval, ToolOutput, ToolResult};
use chrono::{TimeZone, Utc};
use serde_json::json;
use uuid::Uuid;

fn output(text: &str) -> ToolOutput {
    ToolOutput {
        text: text.into(),
        data: Some(Box::new(json!({"k": [1, 2]}))),
        ui: Some(Box::new(json!({"view": "x"}))),
        source_sha256: Some("abc".into()),
    }
}

fn results() -> Vec<ToolResult> {
    vec![
        ToolResult::Completed {
            output: output("done"),
        },
        ToolResult::Completed {
            output: ToolOutput::from("plain"),
        },
        ToolResult::Failed {
            code: "boom".into(),
            message: "it broke".into(),
        },
        ToolResult::Denied {
            message: "no".into(),
        },
        ToolResult::Cancelled { output: None },
        ToolResult::Cancelled {
            output: Some(output("partial")),
        },
        ToolResult::Interrupted { output: None },
        ToolResult::Interrupted {
            output: Some(ToolOutput::from("partial")),
        },
    ]
}

/// Builds a tool item from its raw `(status, output)` pair through the same
/// lifecycle parse the deserializer uses. `with_extras` attaches canonical
/// arguments, an approval and a source hash; the facts each state cannot do
/// without (a gate for awaiting/approved/denied calls, canonical arguments for
/// provider calls that are running or finished) are attached regardless,
/// because the lifecycle cannot represent those states without them.
fn tool_item(
    origin: ToolItemOrigin,
    status: ToolItemStatus,
    output: Option<ToolResult>,
    with_extras: bool,
) -> ToolItem {
    let gated = matches!(
        status,
        ToolItemStatus::AwaitingApproval | ToolItemStatus::Approved | ToolItemStatus::Denied
    );
    let needs_arguments = origin.is_provider()
        && matches!(
            status,
            ToolItemStatus::Running | ToolItemStatus::Completed | ToolItemStatus::Interrupted
        );
    let with_facts = with_extras || gated;
    let lifecycle = ToolItemLifecycle::parse(
        status,
        output,
        (with_facts || needs_arguments).then(|| json!({"path": "a.txt"})),
        with_facts.then(|| ToolApproval {
            title: "Run?".into(),
            details: json!({"cmd": "ls"}),
        }),
        origin.is_provider(),
    )
    .expect("pinned fixture must be a representable lifecycle");
    ToolItem {
        format: ToolRecordFormat::V1,
        id: Uuid::from_u128(7),
        origin,
        name: "read".into(),
        lifecycle,
        input: "{\"path\":\"a.txt\"}".into(),
        source_sha256: with_extras.then(|| "deadbeef".into()),
    }
}

fn tool_items() -> Vec<ToolItem> {
    let mut items = Vec::new();
    for (i, status) in [
        ToolItemStatus::Pending,
        ToolItemStatus::AwaitingApproval,
        ToolItemStatus::Approved,
        ToolItemStatus::Running,
    ]
    .into_iter()
    .enumerate()
    {
        let origin = match i % 3 {
            0 => ToolItemOrigin::Legacy,
            1 => ToolItemOrigin::provider("prov_1", "call_1"),
            _ => ToolItemOrigin::user_context("call_2"),
        };
        items.push(tool_item(origin, status, None, i % 2 == 0));
    }
    for (i, result) in results().into_iter().enumerate() {
        let origin = match i % 3 {
            0 => ToolItemOrigin::provider("prov_1", "call_1"),
            1 => ToolItemOrigin::user_context("call_2"),
            _ => ToolItemOrigin::Legacy,
        };
        let status = match result.status() {
            crate::tool::ToolStatus::Completed => ToolItemStatus::Completed,
            crate::tool::ToolStatus::Failed => ToolItemStatus::Failed,
            crate::tool::ToolStatus::Denied => ToolItemStatus::Denied,
            crate::tool::ToolStatus::Cancelled => ToolItemStatus::Cancelled,
            crate::tool::ToolStatus::Interrupted => ToolItemStatus::Interrupted,
        };
        items.push(tool_item(origin, status, Some(result), i % 2 == 1));
    }
    items
}

fn turns() -> Vec<AssistantTurn> {
    let started_at = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
    let ended_at = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 9).unwrap();
    [
        AssistantTurnStatus::Streaming,
        AssistantTurnStatus::AwaitingToolResponse,
        AssistantTurnStatus::Finalized { ended_at },
        AssistantTurnStatus::Interrupted { ended_at },
    ]
    .into_iter()
    .map(|status| {
        AssistantTurn::for_test(
            TurnStatus::Streaming,
            started_at,
            vec![
                Item::Response(ResponseItem::for_test("hi").with_id(Uuid::from_u128(2))),
                Item::Tool(tool_item(
                    ToolItemOrigin::provider("prov_1", "call_1"),
                    ToolItemStatus::Failed,
                    Some(ToolResult::Failed {
                        code: "c".into(),
                        message: "m".into(),
                    }),
                    true,
                )),
            ],
        )
        .with_id(Uuid::from_u128(1))
        .with_status(status)
    })
    .collect()
}

const RESULTS: &[&str] = &[
    r#"{"status":"completed","output":{"text":"done","data":{"k":[1,2]},"ui":{"view":"x"},"source_sha256":"abc"},"code":null,"message":null}"#,
    r#"{"status":"completed","output":{"text":"plain"},"code":null,"message":null}"#,
    r#"{"status":"failed","output":null,"code":"boom","message":"it broke"}"#,
    r#"{"status":"denied","output":null,"code":null,"message":"no"}"#,
    r#"{"status":"cancelled","output":null,"code":null,"message":null}"#,
    r#"{"status":"cancelled","output":{"text":"partial","data":{"k":[1,2]},"ui":{"view":"x"},"source_sha256":"abc"},"code":null,"message":null}"#,
    r#"{"status":"interrupted","output":null,"code":null,"message":null}"#,
    r#"{"status":"interrupted","output":{"text":"partial"},"code":null,"message":null}"#,
];

const ITEMS: &[&str] = &[
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":null,"name":"read","status":"Pending","input":"{\"path\":\"a.txt\"}","output":null,"source_sha256":"deadbeef"}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"AwaitingApproval","input":"{\"path\":\"a.txt\"}","output":null}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":"call_2","name":"read","status":"Approved","input":"{\"path\":\"a.txt\"}","output":null,"source_sha256":"deadbeef"}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":null,"approval":null,"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":null,"name":"read","status":"Running","input":"{\"path\":\"a.txt\"}","output":null}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":null,"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"Completed","input":"{\"path\":\"a.txt\"}","output":{"status":"completed","output":{"text":"done","data":{"k":[1,2]},"ui":{"view":"x"},"source_sha256":"abc"},"code":null,"message":null}}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":"call_2","name":"read","status":"Completed","input":"{\"path\":\"a.txt\"}","output":{"status":"completed","output":{"text":"plain"},"code":null,"message":null},"source_sha256":"deadbeef"}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":null,"approval":null,"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":null,"name":"read","status":"Failed","input":"{\"path\":\"a.txt\"}","output":{"status":"failed","output":null,"code":"boom","message":"it broke"}}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"Denied","input":"{\"path\":\"a.txt\"}","output":{"status":"denied","output":null,"code":null,"message":"no"},"source_sha256":"deadbeef"}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":null,"approval":null,"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":"call_2","name":"read","status":"Cancelled","input":"{\"path\":\"a.txt\"}","output":{"status":"cancelled","output":null,"code":null,"message":null}}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":null,"name":"read","status":"Cancelled","input":"{\"path\":\"a.txt\"}","output":{"status":"cancelled","output":{"text":"partial","data":{"k":[1,2]},"ui":{"view":"x"},"source_sha256":"abc"},"code":null,"message":null},"source_sha256":"deadbeef"}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":null,"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"Interrupted","input":"{\"path\":\"a.txt\"}","output":{"status":"interrupted","output":null,"code":null,"message":null}}"#,
    r#"{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":null,"call_id":"call_2","name":"read","status":"Interrupted","input":"{\"path\":\"a.txt\"}","output":{"status":"interrupted","output":{"text":"partial"},"code":null,"message":null},"source_sha256":"deadbeef"}"#,
];

const TURNS: &[&str] = &[
    r#"{"id":"00000000-0000-0000-0000-000000000001","started_at":"2026-01-02T03:04:05Z","ended_at":null,"items":[{"Response":{"id":"00000000-0000-0000-0000-000000000002","text":"hi"}},{"Tool":{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"Failed","input":"{\"path\":\"a.txt\"}","output":{"status":"failed","output":null,"code":"c","message":"m"},"source_sha256":"deadbeef"}}],"status":"Streaming"}"#,
    r#"{"id":"00000000-0000-0000-0000-000000000001","started_at":"2026-01-02T03:04:05Z","ended_at":null,"items":[{"Response":{"id":"00000000-0000-0000-0000-000000000002","text":"hi"}},{"Tool":{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"Failed","input":"{\"path\":\"a.txt\"}","output":{"status":"failed","output":null,"code":"c","message":"m"},"source_sha256":"deadbeef"}}],"status":"AwaitingToolResponse"}"#,
    r#"{"id":"00000000-0000-0000-0000-000000000001","started_at":"2026-01-02T03:04:05Z","ended_at":"2026-01-02T03:04:09Z","items":[{"Response":{"id":"00000000-0000-0000-0000-000000000002","text":"hi"}},{"Tool":{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"Failed","input":"{\"path\":\"a.txt\"}","output":{"status":"failed","output":null,"code":"c","message":"m"},"source_sha256":"deadbeef"}}],"status":"Finalized"}"#,
    r#"{"id":"00000000-0000-0000-0000-000000000001","started_at":"2026-01-02T03:04:05Z","ended_at":"2026-01-02T03:04:09Z","items":[{"Response":{"id":"00000000-0000-0000-0000-000000000002","text":"hi"}},{"Tool":{"format":"miso-tool-v1","canonical_arguments":{"path":"a.txt"},"approval":{"title":"Run?","details":{"cmd":"ls"}},"id":"00000000-0000-0000-0000-000000000007","provider_item_id":"prov_1","call_id":"call_1","name":"read","status":"Failed","input":"{\"path\":\"a.txt\"}","output":{"status":"failed","output":null,"code":"c","message":"m"},"source_sha256":"deadbeef"}}],"status":"Interrupted"}"#,
];

fn assert_pinned<T: serde::Serialize>(values: Vec<T>, expected: &[&str]) {
    assert_eq!(values.len(), expected.len());
    for (value, expected) in values.iter().zip(expected) {
        assert_eq!(&serde_json::to_string(value).unwrap(), expected);
    }
}

#[test]
fn tool_results_serialize_to_pinned_strings() {
    assert_pinned(results(), RESULTS);
}

#[test]
fn tool_items_serialize_to_pinned_strings() {
    assert_pinned(tool_items(), ITEMS);
}

#[test]
fn assistant_turns_serialize_to_pinned_strings() {
    assert_pinned(turns(), TURNS);
}

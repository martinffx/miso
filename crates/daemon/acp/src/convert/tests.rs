use super::*;
use agent_client_protocol::v1::schema::{
    ContentBlock, PlanEntryPriority, PlanEntryStatus, ToolCallContent, ToolCallStatus, ToolKind,
};
use miso_core::shell::ShellOutputChunk;
use miso_core::todo::TodoStatus;
use miso_core::types::{ToolItemOrigin, ToolItemStatus, fixture_tool_result};
use serde_json::{Value, json};
use std::path::PathBuf;

const ROOT: &str = "/work/space";

fn approval() -> miso_core::tool::ApprovalRequest {
    miso_core::tool::ApprovalRequest {
        title: "approve".into(),
        details: json!({}),
        subject: miso_core::tool::ApprovalSubject::Other,
    }
}

/// A tool item in `status` whose canonical arguments are `arguments`, when it has any yet.
fn item(name: &str, status: ToolItemStatus, arguments: Option<Value>, text: &str) -> ToolItem {
    let input = arguments.clone().unwrap_or_default().to_string();
    let result = (!status.is_open()).then(|| fixture_tool_result(status, text.to_string()));
    match arguments {
        Some(arguments)
            if matches!(
                status,
                ToolItemStatus::AwaitingApproval | ToolItemStatus::Approved
            ) =>
        {
            ToolItem::fixture_gated(name, input, status, arguments, approval())
        }
        Some(arguments) if status != ToolItemStatus::Pending => {
            ToolItem::fixture(name, input, status, result).with_gate(arguments, approval())
        }
        _ => ToolItem::fixture(name, input, status, result),
    }
}

fn call(tool: &ToolItem) -> ToolCall {
    tool_call(tool, Path::new(ROOT), None)
}

fn texts(call: &ToolCall) -> Vec<String> {
    call.content
        .iter()
        .filter_map(|content| match content {
            ToolCallContent::Content(content) => match &content.content {
                ContentBlock::Text(text) => Some(text.text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn diffs(call: &ToolCall) -> Vec<(PathBuf, Option<String>, String)> {
    call.content
        .iter()
        .filter_map(|content| match content {
            ToolCallContent::Diff(diff) => Some((
                diff.path.clone(),
                diff.old_text.clone(),
                diff.new_text.clone(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn every_tool_kind_maps_to_its_acp_kind() {
    for (name, expected) in [
        ("read", ToolKind::Read),
        ("write", ToolKind::Edit),
        ("edit", ToolKind::Edit),
        ("shell", ToolKind::Execute),
        ("todo", ToolKind::Other),
        ("skill", ToolKind::Other),
        ("question", ToolKind::Other),
        ("spawn_agent", ToolKind::Other),
    ] {
        let tool = item(name, ToolItemStatus::Running, None, "");
        assert_eq!(call(&tool).kind, expected, "{name}");
    }
}

#[test]
fn every_status_maps_as_the_design_gives() {
    for (status, expected) in [
        (ToolItemStatus::Pending, ToolCallStatus::Pending),
        (ToolItemStatus::AwaitingApproval, ToolCallStatus::Pending),
        (ToolItemStatus::Approved, ToolCallStatus::Pending),
        (ToolItemStatus::Running, ToolCallStatus::InProgress),
        (ToolItemStatus::Completed, ToolCallStatus::Completed),
        (ToolItemStatus::Failed, ToolCallStatus::Failed),
        (ToolItemStatus::Denied, ToolCallStatus::Failed),
        (ToolItemStatus::Cancelled, ToolCallStatus::Failed),
        (ToolItemStatus::Interrupted, ToolCallStatus::Failed),
    ] {
        let arguments = (status != ToolItemStatus::Pending).then(|| json!({"command": "ls"}));
        let tool = item("shell", status, arguments, "out");
        assert_eq!(call(&tool).status, expected, "{status:?}");
    }
}

#[test]
fn the_call_id_is_the_item_id() {
    let tool = item("read", ToolItemStatus::Running, None, "");
    assert_eq!(call(&tool).tool_call_id.to_string(), tool.id().to_string());
}

#[test]
fn read_sends_the_absolute_location_and_the_line_it_starts_from() {
    for (path, expected) in [
        ("src/a.rs", "/work/space/src/a.rs"),
        ("/skills/b.md", "/skills/b.md"),
    ] {
        let arguments = json!({"path": path, "offset": 40, "limit": 10});
        let tool = item(
            "read",
            ToolItemStatus::Completed,
            Some(arguments),
            "40: text",
        );

        let call = call(&tool);

        assert_eq!(call.locations.len(), 1);
        assert_eq!(call.locations[0].path, PathBuf::from(expected));
        assert_eq!(call.locations[0].line, Some(40));
        assert_eq!(texts(&call).len(), 1);
    }
}

#[test]
fn edit_sends_a_diff_and_the_absolute_location() {
    let arguments = json!({"path": "src/a.rs", "old_string": "one", "new_string": "two"});
    let tool = item("edit", ToolItemStatus::Completed, Some(arguments), "Edited");

    let call = call(&tool);

    let path = PathBuf::from("/work/space/src/a.rs");
    assert_eq!(
        diffs(&call),
        vec![(path.clone(), Some("one".into()), "two".into())]
    );
    assert_eq!(call.locations.len(), 1);
    assert_eq!(call.locations[0].path, path);
    assert_eq!(call.title, "edit src/a.rs");
    assert!(texts(&call).is_empty());
}

#[test]
fn an_absolute_path_stays_as_it_is() {
    let arguments = json!({"path": "/work/space/b.rs", "old_string": "x", "new_string": "y"});
    let tool = item("edit", ToolItemStatus::Running, Some(arguments), "");

    assert_eq!(diffs(&call(&tool))[0].0, PathBuf::from("/work/space/b.rs"));
}

#[test]
fn write_sends_a_diff_with_no_old_text() {
    let arguments = json!({"path": "new.txt", "content": "hello"});
    let tool = item(
        "write",
        ToolItemStatus::Completed,
        Some(arguments),
        "Created",
    );

    let call = call(&tool);

    assert_eq!(
        diffs(&call),
        vec![(PathBuf::from("/work/space/new.txt"), None, "hello".into())]
    );
    assert_eq!(call.locations[0].path, PathBuf::from("/work/space/new.txt"));
}

#[test]
fn a_failed_edit_keeps_its_diff_and_says_why() {
    let arguments = json!({"path": "a.rs", "old_string": "one", "new_string": "two"});
    for status in [
        ToolItemStatus::Failed,
        ToolItemStatus::Denied,
        ToolItemStatus::Cancelled,
    ] {
        let tool = item("edit", status, Some(arguments.clone()), "no such text");

        let call = call(&tool);

        assert_eq!(call.status, ToolCallStatus::Failed, "{status:?}");
        assert_eq!(diffs(&call).len(), 1, "{status:?}");
        assert!(
            texts(&call)
                .iter()
                .any(|text| text.contains("no such text")),
            "{status:?}"
        );
    }
}

#[test]
fn an_edit_whose_arguments_are_not_known_or_not_valid_has_no_diff() {
    let unprepared = item("edit", ToolItemStatus::Pending, None, "");
    let invalid = item(
        "edit",
        ToolItemStatus::Running,
        Some(json!({"path": 3, "old_string": ["x"]})),
        "",
    );
    let blank = item(
        "write",
        ToolItemStatus::Running,
        Some(json!({"path": " ", "content": "x"})),
        "",
    );

    let invalid_read = item(
        "read",
        ToolItemStatus::Running,
        Some(json!({"path": 3})),
        "",
    );
    let blank_read = item(
        "read",
        ToolItemStatus::Running,
        Some(json!({"path": " ", "offset": 1})),
        "",
    );

    for tool in [unprepared, invalid, blank, invalid_read, blank_read] {
        let call = call(&tool);
        assert!(call.content.is_empty());
        assert!(call.locations.is_empty());
        assert_eq!(call.title, tool.name());
    }
}

#[test]
fn a_shell_call_shows_its_canonical_command_not_the_raw_input() {
    let tool = ToolItem::fixture(
        "shell",
        r#"{"command": "echo raw", "command": "echo twice"}"#,
        ToolItemStatus::Running,
        None,
    )
    .with_gate(
        json!({"command": "echo canonical", "timeout_ms": 1000}),
        approval(),
    );

    let call = call(&tool);

    assert_eq!(call.title, "echo canonical");
    assert_eq!(
        call.raw_input,
        Some(json!({"command": "echo canonical", "timeout_ms": 1000}))
    );
}

#[test]
fn a_shell_call_without_parsed_arguments_is_titled_shell() {
    for input in ["", r#"{"comm"#, "[1]", r#"{"command": 4}"#] {
        let tool = ToolItem::fixture("shell", input, ToolItemStatus::Pending, None);

        let call = call(&tool);

        assert_eq!(call.title, "shell");
        assert_eq!(call.kind, ToolKind::Execute);
        assert_eq!(call.status, ToolCallStatus::Pending);
        assert!(call.content.is_empty());
    }
}

#[test]
fn a_long_multi_line_command_is_one_short_title() {
    let command = format!("echo {}\n  second line", "x".repeat(200));
    let tool = item(
        "shell",
        ToolItemStatus::Running,
        Some(json!({"command": command})),
        "",
    );

    let title = call(&tool).title;

    assert!(!title.contains('\n'));
    assert!(title.chars().count() <= 80, "{title}");
    assert!(title.starts_with("echo xxx"));
}

#[test]
fn a_running_shell_call_shows_its_live_output() {
    let tool = item(
        "shell",
        ToolItemStatus::Running,
        Some(json!({"command": "make"})),
        "",
    );
    let progress = ToolProgress {
        text: "fallback".into(),
        data: Some(Box::new(json!({
            "chunks": [
                ShellOutputChunk::Stdout("compiling".into()),
                ShellOutputChunk::Stderr("warning".into()),
                ShellOutputChunk::Stderr(" two\n".into()),
            ],
            "lines": 9,
        }))),
        started_at: None,
    };

    let call = tool_call(&tool, Path::new(ROOT), Some(&progress));

    assert_eq!(call.status, ToolCallStatus::InProgress);
    assert_eq!(texts(&call), vec![fenced("compiling\nwarning two\n")]);
}

#[test]
fn live_output_without_chunks_falls_back_to_the_progress_text() {
    let tool = item("read", ToolItemStatus::Running, None, "");
    let progress = ToolProgress {
        text: "reading".into(),
        data: None,
        started_at: None,
    };

    let call = tool_call(&tool, Path::new(ROOT), Some(&progress));

    assert_eq!(texts(&call), vec![fenced("reading")]);
}

#[test]
fn a_finished_shell_call_shows_its_result_as_miso_shows_it() {
    let result = miso_core::tool::ToolResult::Completed {
        output: miso_core::tool::ToolOutput {
            data: Some(Box::new(
                serde_json::to_value(miso_core::shell::ShellResult::completed(
                    "tail of output\n",
                    "",
                    Some(2),
                    None,
                    false,
                    true,
                    false,
                ))
                .unwrap(),
            )),
            ..Default::default()
        },
    };
    let tool = ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None)
        .with_gate(json!({"command": "make"}), approval())
        .with_result(result);

    let call = call(&tool);

    assert_eq!(call.status, ToolCallStatus::Completed);
    assert_eq!(
        texts(&call),
        vec![fenced("exit code: 2\nstdout (truncated):\ntail of output")]
    );
}

#[test]
fn a_user_shell_call_converts_like_any_shell_call() {
    let tool = ToolItem::fixture(
        "shell",
        r#"{"command":"ls"}"#,
        ToolItemStatus::Running,
        None,
    )
    .with_origin(ToolItemOrigin::user_context("call_miso_shell_1"))
    .with_gate(json!({"command": "ls"}), approval());

    let call = call(&tool);

    assert_eq!(call.title, "ls");
    assert_eq!(call.kind, ToolKind::Execute);
    assert_eq!(call.status, ToolCallStatus::InProgress);
}

#[test]
fn another_tool_sends_its_text_output() {
    let tool = item("read", ToolItemStatus::Completed, None, "file text");

    assert_eq!(texts(&call(&tool)), vec![fenced("file text")]);
}

#[test]
fn a_todo_call_sends_no_content_because_the_plan_carries_it() {
    let tool = item("todo", ToolItemStatus::Completed, None, "3 todos");

    assert!(call(&tool).content.is_empty());
}

#[test]
fn todos_become_plan_entries() {
    let todos = [
        TodoItem {
            content: "a".into(),
            status: TodoStatus::Todo,
        },
        TodoItem {
            content: "b".into(),
            status: TodoStatus::InProgress,
        },
        TodoItem {
            content: "c".into(),
            status: TodoStatus::Done,
        },
    ];

    let plan = plan(&todos);

    let entries: Vec<_> = plan
        .entries
        .iter()
        .map(|entry| {
            (
                entry.content.as_str(),
                entry.status.clone(),
                entry.priority.clone(),
            )
        })
        .collect();
    assert_eq!(
        entries,
        vec![
            ("a", PlanEntryStatus::Pending, PlanEntryPriority::Medium),
            ("b", PlanEntryStatus::InProgress, PlanEntryPriority::Medium),
            ("c", PlanEntryStatus::Completed, PlanEntryPriority::Medium),
        ]
    );
    assert!(super::plan(&[]).entries.is_empty());
}

fn usage_of(used: u64, window: Option<u64>, cost: u64, incomplete: bool) -> SessionUsage {
    serde_json::from_value(json!({
        "tokens": {"input": 0, "cached": 0, "output": 0},
        "cost": cost,
        "cost_incomplete": incomplete,
        "last_call": {"used": used, "window": window},
    }))
    .unwrap()
}

#[test]
fn usage_reports_context_fill_and_cost_in_usd() {
    let update = usage(&usage_of(1_200, Some(200_000), 2_500_000, false)).unwrap();

    assert_eq!((update.used, update.size), (1_200, 200_000));
    let cost = update.cost.unwrap();
    assert_eq!(cost.currency, "USD");
    assert!((cost.amount - 2.5).abs() < 1e-9);
}

#[test]
fn usage_without_a_window_or_a_call_is_not_reported() {
    assert!(usage(&usage_of(1_200, None, 5, false)).is_none());
    assert!(usage(&usage_of(1_200, Some(0), 5, false)).is_none());
    assert!(usage(&SessionUsage::default()).is_none());
}

#[test]
fn usage_with_no_known_cost_omits_the_cost() {
    let update = usage(&usage_of(10, Some(100), 0, true)).unwrap();

    assert!(update.cost.is_none());
}

#[test]
fn output_with_backticks_and_markup_is_fenced_so_that_it_is_shown_as_it_is() {
    let output = "```\n<!-- hidden -->\n# not a heading\n````";
    let tool = item("read", ToolItemStatus::Completed, None, output);
    let texts = texts(&call(&tool));
    let [shown] = &texts[..] else {
        panic!("one block")
    };
    let fence = "`".repeat(5);
    assert_eq!(shown, &format!("{fence}\n{output}\n{fence}"));
}

#[test]
fn a_command_that_reorders_text_is_titled_escaped() {
    let tool = item(
        "shell",
        ToolItemStatus::Running,
        Some(json!({"command": "ls \u{202e}txt.sh"})),
        "",
    );

    assert_eq!(call(&tool).title, "ls \\u{202e}txt.sh");
}

#[test]
fn a_path_that_hides_text_is_titled_escaped() {
    let arguments = json!({"path": "a\u{200b}.rs", "old_string": "one", "new_string": "two"});
    let tool = item("edit", ToolItemStatus::Running, Some(arguments), "");

    assert_eq!(call(&tool).title, "edit a\\u{200b}.rs");
}

use super::*;

/// A User Turn holding the `!command` message and its settled `shell` Tool Item.
fn shell_turn(command: &str, status: UserTurnStatus, tool: ToolItemStatus, output: &str) -> Turn {
    let Turn::User(user) = user_turn(&format!("!{command}"), status) else {
        unreachable!()
    };
    let tool = ToolItem::fixture(
        "shell",
        serde_json::json!({ "command": command }).to_string(),
        tool,
        Some(crate::agent::types::fixture_tool_result(
            tool,
            output.to_string(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("call_miso_shell_1"));
    Turn::User(user.with_tool_item(tool))
}

fn user_shell_prompt(output: &str) -> Vec<PromptTurn> {
    vec![
        PromptTurn::User {
            content: "!ls".into(),
        },
        PromptTurn::ToolCall {
            call_id: "call_miso_shell_1".into(),
            name: "shell".into(),
            arguments: serde_json::json!({ "command": "ls" }).to_string(),
        },
        PromptTurn::ToolOutput {
            call_id: "call_miso_shell_1".into(),
            output: output.into(),
        },
    ]
}

#[test]
fn a_submitted_user_shell_call_projects_message_then_synthetic_call_and_output() {
    let session = Session::with_turns_for_test(vec![
        shell_turn(
            "ls",
            UserTurnStatus::Submitting,
            ToolItemStatus::Completed,
            "a\nb",
        ),
        user_turn("what did it show", UserTurnStatus::Submitting),
    ]);

    let mut expected = user_shell_prompt("a\nb");
    expected.push(PromptTurn::User {
        content: "what did it show".into(),
    });
    assert_eq!(prompt_turns_for_pending_call(&session), expected);
}

#[test]
fn an_interrupted_user_shell_call_projects_its_partial_output() {
    let session = Session::with_turns_for_test(vec![shell_turn(
        "ls",
        UserTurnStatus::Done,
        ToolItemStatus::Interrupted,
        "partial",
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        user_shell_prompt("partial")
    );
}

#[test]
fn a_recorded_user_shell_call_is_held_until_a_call_selects_it() {
    let session = Session::with_turns_for_test(vec![
        user_turn("earlier", UserTurnStatus::Done),
        shell_turn(
            "ls",
            UserTurnStatus::Recorded,
            ToolItemStatus::Completed,
            "a",
        ),
    ]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![PromptTurn::User {
            content: "earlier".into()
        }]
    );
}

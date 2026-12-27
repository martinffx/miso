use super::*;
use crate::miso_core::shell::ShellResult;

fn shell_result(result: ShellResult) -> crate::miso_core::tool::ToolResult {
    crate::miso_core::tool::ToolResult::from_execution(
        crate::agent::tools::shell::shell_execution_result(result),
        true,
    )
}

fn ls_result() -> crate::miso_core::tool::ToolResult {
    shell_result(ShellResult::completed(
        "a\nb\n",
        "",
        Some(0),
        None,
        false,
        false,
        false,
    ))
}

const LS_OUTPUT: &str = "exit code: 0\nstdout:\na\nb";

/// A User Turn holding the `!command` text and its settled `shell` Tool Item.
fn shell_turn(
    command: &str,
    status: UserTurnStatus,
    tool: ToolItemStatus,
    result: crate::miso_core::tool::ToolResult,
) -> Turn {
    let Turn::User(user) = user_turn(&format!("!{command}"), status) else {
        unreachable!()
    };
    let tool = ToolItem::fixture(
        "shell",
        serde_json::json!({ "command": command }).to_string(),
        tool,
        Some(result),
    )
    .with_origin(ToolItemOrigin::user_context("call_miso_shell_1"));
    Turn::User(user.with_tool_item(tool))
}

/// The call and its output, which is all the model is sent of a User Shell Call.
fn user_shell_prompt(output: &str) -> Vec<PromptTurn> {
    vec![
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
fn a_user_shell_call_projects_exactly_the_call_and_its_output() {
    let session = Session::with_turns_for_test(vec![shell_turn(
        "ls",
        UserTurnStatus::Submitting,
        ToolItemStatus::Completed,
        ls_result(),
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        user_shell_prompt(LS_OUTPUT)
    );
}

#[test]
fn a_submitted_user_shell_call_sends_no_message_before_a_later_prompt() {
    let session = Session::with_turns_for_test(vec![
        shell_turn(
            "ls",
            UserTurnStatus::Submitting,
            ToolItemStatus::Completed,
            ls_result(),
        ),
        user_turn("what did it show", UserTurnStatus::Submitting),
    ]);

    let mut expected = user_shell_prompt(LS_OUTPUT);
    expected.push(PromptTurn::User {
        content: "what did it show".into(),
    });
    assert_eq!(prompt_turns_for_pending_call(&session), expected);
}

#[test]
fn an_interrupted_user_shell_call_projects_its_call_and_partial_output() {
    let session = Session::with_turns_for_test(vec![shell_turn(
        "ls",
        UserTurnStatus::Done,
        ToolItemStatus::Interrupted,
        shell_result(ShellResult::interrupted("partial", "")),
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        user_shell_prompt("interrupted\nstdout:\npartial")
    );
}

#[test]
fn a_cancelled_user_shell_call_projects_its_call_and_output() {
    let session = Session::with_turns_for_test(vec![shell_turn(
        "ls",
        UserTurnStatus::Done,
        ToolItemStatus::Cancelled,
        crate::miso_core::tool::ToolResult::from_execution(
            Err(crate::miso_core::tool::ToolError::cancelled()),
            false,
        ),
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        user_shell_prompt("Tool execution cancelled.")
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
            ls_result(),
        ),
    ]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![PromptTurn::User {
            content: "earlier".into()
        }]
    );
}

#[test]
fn a_model_shell_call_and_a_user_shell_call_with_the_same_result_project_the_same_output() {
    let model = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        vec![Item::Tool(
            ToolItem::fixture(
                "shell",
                serde_json::json!({ "command": "ls" }).to_string(),
                ToolItemStatus::Completed,
                Some(ls_result()),
            )
            .with_origin(ToolItemOrigin::provider(
                "fc_1".to_string(),
                "call_miso_shell_1".to_string(),
            )),
        )],
    )]);
    let user = Session::with_turns_for_test(vec![shell_turn(
        "ls",
        UserTurnStatus::Done,
        ToolItemStatus::Completed,
        ls_result(),
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&model),
        prompt_turns_for_pending_call(&user)
    );
}

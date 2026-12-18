use super::*;

#[test]
fn processed_user_turns_become_prompt_user_turns() {
    let session = Session::with_turns_for_test(vec![user_turn("hello", UserTurnStatus::Done)]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![PromptTurn::User {
            content: "hello".to_string(),
        }]
    );
}

#[test]
fn multi_item_user_turns_join_with_blank_lines() {
    let session = Session::with_turns_for_test(vec![user_turn_with_items(
        &["first", "second", "third"],
        UserTurnStatus::Done,
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![PromptTurn::User {
            content: "first\n\nsecond\n\nthird".to_string(),
        }]
    );
}

#[test]
fn finalized_and_interrupted_assistant_turns_become_prompt_assistant_turns() {
    let session = Session::with_turns_for_test(vec![
        assistant_turn(TurnStatus::Finalized, vec![response_item("done")]),
        assistant_turn(TurnStatus::Interrupted, vec![response_item("partial")]),
    ]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![
            PromptTurn::Assistant {
                content: "done".to_string(),
            },
            PromptTurn::Assistant {
                content: "partial".to_string(),
            },
        ]
    );
}

#[test]
fn streaming_assistant_turns_are_excluded() {
    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Streaming,
        vec![response_item("live")],
    )]);

    assert!(prompt_turns_for_pending_call(&session).is_empty());
}

#[test]
fn unprepared_user_turns_are_excluded_from_current_prompt() {
    let session = Session::with_turns_for_test(vec![
        user_turn("processed", UserTurnStatus::Done),
        assistant_turn(TurnStatus::Finalized, vec![response_item("reply")]),
        user_turn("submitting one", UserTurnStatus::Submitting),
        user_turn("future", UserTurnStatus::Pending),
        user_turn("reading", UserTurnStatus::Materializing),
        user_turn("ready", UserTurnStatus::Ready),
    ]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![
            PromptTurn::User {
                content: "processed".to_string(),
            },
            PromptTurn::Assistant {
                content: "reply".to_string(),
            },
            PromptTurn::User {
                content: "submitting one".to_string(),
            },
        ]
    );
}

#[test]
fn interrupted_assistant_history_stays_visible_before_promoted_steering_turn() {
    let session = Session::with_turns_for_test(vec![
        user_turn("processed", UserTurnStatus::Done),
        assistant_turn(
            TurnStatus::Interrupted,
            vec![
                response_item("assistant asks: "),
                Item::Tool(
                    ToolItem::fixture(
                        "approval",
                        "Need approval?",
                        ToolItemStatus::Completed,
                        Some(crate::agent::types::fixture_tool_result(
                            ToolItemStatus::Completed,
                            "approved".to_string(),
                        )),
                    )
                    .with_origin(ToolItemOrigin::provider("fc_1", "call_1")),
                ),
            ],
        ),
        user_turn_with_items(&["follow up", "with detail"], UserTurnStatus::Submitting),
        user_turn("future", UserTurnStatus::Pending),
    ]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![
            PromptTurn::User {
                content: "processed".to_string(),
            },
            PromptTurn::Assistant {
                content: "assistant asks: ".to_string(),
            },
            PromptTurn::ToolCall {
                call_id: "call_1".to_string(),
                name: "approval".to_string(),
                arguments: "Need approval?".to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: "call_1".to_string(),
                output: "approved".to_string(),
            },
            PromptTurn::User {
                content: "follow up\n\nwith detail".to_string(),
            },
        ]
    );
}

#[test]
fn multiple_response_items_concatenate_without_inserted_separator() {
    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        vec![response_item("hello"), response_item(" world")],
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![PromptTurn::Assistant {
            content: "hello world".to_string(),
        }]
    );
}

#[test]
fn response_text_around_an_unprojected_tool_joins_into_one_turn_with_a_blank_line() {
    for status in [
        ToolItemStatus::Cancelled,
        ToolItemStatus::Running,
        ToolItemStatus::Interrupted,
    ] {
        let output = matches!(
            status,
            ToolItemStatus::Cancelled | ToolItemStatus::Interrupted
        )
        .then(|| crate::agent::types::fixture_tool_result(status, "partial".to_string()));
        let session = Session::with_turns_for_test(vec![assistant_turn(
            TurnStatus::Finalized,
            vec![
                response_item("a"),
                Item::Tool(ToolItem::fixture("shell", "pwd", status, output)),
                response_item("b"),
            ],
        )]);

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![PromptTurn::Assistant {
                content: "a\n\nb".to_string(),
            }],
            "status {status:?}"
        );
    }
}

#[test]
fn summary_and_non_terminal_tool_placeholders_are_excluded() {
    let session = Session::with_turns_for_test(vec![
        Turn::Summary(SummaryTurn::for_test(timestamp(), "summary")),
        assistant_turn(
            TurnStatus::Finalized,
            vec![
                reasoning_item("hidden", Some("encrypted")),
                Item::Tool(ToolItem::fixture(
                    "bash",
                    "pwd",
                    ToolItemStatus::Running,
                    None,
                )),
            ],
        ),
    ]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![PromptTurn::Reasoning {
            provider_id: Some("rs_1".to_string()),
            summaries: vec!["hidden".to_string()],
            content: Vec::new(),
            encrypted_content: Some("encrypted".to_string()),
        }]
    );
}

#[test]
fn correlated_settled_tool_items_project_native_call_and_result_pairs() {
    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        vec![
            Item::Tool(
                ToolItem::fixture(
                    "shell",
                    r#"{"command":"pwd"}"#,
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        r#"{"status":"completed"}"#.to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::provider(
                    "fc_completed".to_string(),
                    "call_completed".to_string(),
                )),
            ),
            Item::Tool(
                ToolItem::fixture(
                    "shell",
                    r#"{"command":"rm -rf /"}"#,
                    ToolItemStatus::Denied,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Denied,
                        "denied by user".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::provider(
                    "fc_denied".to_string(),
                    "call_denied".to_string(),
                )),
            ),
            Item::Tool(
                ToolItem::fixture(
                    "shell",
                    "invalid json",
                    ToolItemStatus::Failed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Failed,
                        r#"{"status":"error"}"#.to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::provider(
                    "fc_failed".to_string(),
                    "call_failed".to_string(),
                )),
            ),
        ],
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![
            PromptTurn::ToolCall {
                call_id: "call_completed".to_string(),
                name: "shell".to_string(),
                arguments: r#"{"command":"pwd"}"#.to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: "call_completed".to_string(),
                output: r#"{"status":"completed"}"#.to_string(),
            },
            PromptTurn::ToolCall {
                call_id: "call_denied".to_string(),
                name: "shell".to_string(),
                arguments: r#"{"command":"rm -rf /"}"#.to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: "call_denied".to_string(),
                output: "Denied: denied by user".to_string(),
            },
            PromptTurn::ToolCall {
                call_id: "call_failed".to_string(),
                name: "shell".to_string(),
                arguments: "invalid json".to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: "call_failed".to_string(),
                output: "Error [test_failure]: {\"status\":\"error\"}".to_string(),
            },
        ]
    );
}

#[test]
fn correlated_in_flight_and_interrupted_tool_items_are_excluded() {
    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        [
            ToolItemStatus::AwaitingApproval,
            ToolItemStatus::Running,
            ToolItemStatus::Cancelled,
            ToolItemStatus::Interrupted,
        ]
        .into_iter()
        .map(|status| {
            // Only the terminal statuses here (Cancelled/Interrupted) can
            // carry a result; the non-terminal ones (AwaitingApproval/
            // Running) are exercised without one. Exclusion from the
            // projection depends only on `status`, not on whether a
            // result is present, so this preserves the test's intent
            // exactly.
            let output = matches!(
                status,
                ToolItemStatus::Cancelled | ToolItemStatus::Interrupted
            )
            .then(|| crate::agent::types::fixture_tool_result(status, "partial".to_string()));
            Item::Tool(
                ToolItem::fixture("shell", "pwd", status, output).with_origin(
                    ToolItemOrigin::provider("fc_123".to_string(), "call_123".to_string()),
                ),
            )
        })
        .collect(),
    )]);

    assert!(prompt_turns_for_pending_call(&session).is_empty());
}

#[test]
fn correlated_open_tool_items_without_results_are_excluded() {
    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        // A terminal status always carries a result once
        // `ToolItemLifecycle` (miso-0ff.27) backs it, so "no result yet"
        // is exercised here via a still-open status instead — the
        // exclusion this test pins down (`model_output()` returning
        // `None`) is the same either way.
        vec![Item::Tool(
            ToolItem::fixture("shell", "invalid json", ToolItemStatus::Running, None).with_origin(
                ToolItemOrigin::provider("fc_123".to_string(), "call_123".to_string()),
            ),
        )],
    )]);

    assert!(prompt_turns_for_pending_call(&session).is_empty());
}

#[test]
fn an_interrupted_turn_ends_with_what_it_left_out() {
    let shell = |status| {
        let result = crate::agent::types::fixture_tool_result(status, "partial".to_string());
        Item::Tool(ToolItem::fixture("shell", "pwd", status, Some(result)))
    };
    let stopped = |status| {
        let Item::Tool(tool) = shell(status) else {
            unreachable!()
        };
        StoppedCall {
            name: "shell".to_string(),
            arguments: "pwd".to_string(),
            output: tool.model_output().unwrap(),
        }
    };
    let last = |status, items| {
        let session = Session::with_turns_for_test(vec![assistant_turn(status, items)]);
        prompt_turns_for_pending_call(&session).pop()
    };
    use ToolItemStatus::{Cancelled, Completed, Interrupted};

    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Interrupted,
        vec![
            response_item("a"),
            shell(Cancelled),
            response_item("b"),
            shell(Interrupted),
        ],
    )]);
    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![
            PromptTurn::Assistant {
                content: "a\n\nb".to_string(),
            },
            PromptTurn::Stopped {
                calls: vec![stopped(Cancelled), stopped(Interrupted)],
            },
        ]
    );
    assert_eq!(
        last(
            TurnStatus::Interrupted,
            vec![shell(Completed), shell(Cancelled)]
        ),
        Some(PromptTurn::Stopped {
            calls: vec![stopped(Cancelled)],
        })
    );
    let nothing_said = Some(PromptTurn::Stopped { calls: Vec::new() });
    assert_eq!(last(TurnStatus::Interrupted, Vec::new()), nothing_said);
    assert_eq!(
        last(TurnStatus::Interrupted, vec![reasoning_item("hmm", None)]),
        nothing_said
    );

    for (status, items) in [
        (TurnStatus::Interrupted, vec![response_item("partial")]),
        (TurnStatus::Interrupted, vec![shell(Completed)]),
        (
            TurnStatus::Finalized,
            vec![response_item("a"), shell(Cancelled)],
        ),
        (TurnStatus::Finalized, vec![reasoning_item("hmm", None)]),
    ] {
        let last = last(status, items);
        assert!(
            last.is_some() && !matches!(last, Some(PromptTurn::Stopped { .. })),
            "{last:?}"
        );
    }
}

#[test]
fn only_a_provider_failure_drops_what_a_turn_left_out() {
    use crate::agent::types::{AssistantTurnStatus, InterruptCause};
    let cut_off = |cause| {
        let Turn::Assistant(mut turn) = assistant_turn(TurnStatus::Interrupted, Vec::new()) else {
            unreachable!()
        };
        let ended_at = turn.ended_at().unwrap();
        turn.set_status_for_test(AssistantTurnStatus::Interrupted { ended_at, cause });
        prompt_turns_for_pending_call(&Session::with_turns_for_test(vec![Turn::Assistant(turn)]))
    };

    for cause in [
        InterruptCause::UserStop,
        InterruptCause::Steering,
        InterruptCause::Restart,
    ] {
        assert_eq!(
            cut_off(cause),
            vec![PromptTurn::Stopped { calls: Vec::new() }],
            "{cause:?}"
        );
    }
    assert_eq!(cut_off(InterruptCause::ProviderFailure), Vec::new());
}

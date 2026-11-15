use super::*;

#[test]
fn unchanged_snapshots_reuse_normalized_path_across_submitting_turns_and_replay() {
    let session = Session::with_turns_for_test(vec![
        snapshot_turn("missing/file", Some("a"), "A", UserTurnStatus::Done),
        snapshot_turn(
            "./missing//file",
            Some("a"),
            "A",
            UserTurnStatus::Submitting,
        ),
        snapshot_turn("missing/file", Some("a"), "A", UserTurnStatus::Submitting),
    ]);
    let restored = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    let prompt = prompt_turns_for_pending_call(&restored);
    assert_eq!(prompt.len(), 5); // Three User messages and one call/output pair.
    assert_eq!(
        prompt
            .iter()
            .filter(|turn| matches!(turn, PromptTurn::User { .. }))
            .count(),
        3
    );
    assert_eq!(prompt, prompt_turns_for_pending_call(&session));
}

#[test]
fn file_versions_compare_with_latest_snapshot_including_reversions() {
    assert_eq!(
        projected_outputs(vec![
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
            snapshot_turn("file", Some("b"), "B", UserTurnStatus::Done),
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Submitting),
        ]),
        ["A", "B", "A"]
    );
}

#[test]
fn snapshots_require_matching_options_output_and_whole_file_hash() {
    let mut offset = snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done);
    let Turn::User(user) = &mut offset else {
        unreachable!()
    };
    Arc::make_mut(&mut user.tool_items_mut_for_test()[0]).input =
        r#"{"path":"file","offset":2,"limit":2000}"#.to_string();
    let mut limit = snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done);
    let Turn::User(user) = &mut limit else {
        unreachable!()
    };
    Arc::make_mut(&mut user.tool_items_mut_for_test()[0]).input =
        r#"{"path":"file","offset":2,"limit":100}"#.to_string();
    assert_eq!(
        projected_outputs(vec![
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
            snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done),
            offset,
            limit,
            snapshot_turn("file", Some("b"), "A", UserTurnStatus::Done),
            snapshot_turn(
                "file",
                Some("b"),
                "different rendering",
                UserTurnStatus::Submitting
            ),
        ]),
        ["A", "A", "A", "A", "A", "different rendering"]
    );
}

#[test]
fn legacy_snapshots_invalidate_reuse_and_distinct_paths_remain_distinct() {
    assert_eq!(
        projected_outputs(vec![
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
            snapshot_turn("file", None, "A", UserTurnStatus::Done),
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
            snapshot_turn("alias", Some("a"), "A", UserTurnStatus::Submitting),
        ]),
        ["A", "A", "A", "A"]
    );
    assert_eq!(
        projected_outputs(vec![snapshot_turn(
            "file",
            Some("a"),
            "A",
            UserTurnStatus::Submitting
        )]),
        ["A"]
    );
}

#[test]
fn excluded_turns_do_not_establish_or_replace_snapshot_baselines() {
    assert_eq!(
        projected_outputs(vec![
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Pending),
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Materializing),
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Ready),
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
            snapshot_turn("file", Some("b"), "B", UserTurnStatus::Ready),
            snapshot_turn("file", Some("a"), "A", UserTurnStatus::Submitting),
        ]),
        ["A"]
    );
}

#[test]
fn provider_mutations_invalidate_only_identifiable_paths() {
    for (name, input, expected) in [
        (
            "write",
            r#"{"path":"./file","content":"A"}"#,
            vec!["A", "B", "written", "A"],
        ),
        (
            "edit",
            r#"{"path":"file","old_string":"A","new_string":"A"}"#,
            vec!["A", "B", "written", "A"],
        ),
        ("write", "invalid", vec!["A", "B", "written", "A", "B"]),
    ] {
        let mutation = Item::Tool(
            ToolItem::fixture(
                name,
                input,
                ToolItemStatus::Completed,
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "written".to_string(),
                )),
            )
            .with_origin(ToolItemOrigin::user_context("mutation")),
        );
        assert_eq!(
            projected_outputs(vec![
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Done),
                snapshot_turn("other", Some("b"), "B", UserTurnStatus::Done),
                assistant_turn(TurnStatus::Finalized, vec![mutation]),
                snapshot_turn("file", Some("a"), "A", UserTurnStatus::Submitting),
                snapshot_turn("other", Some("b"), "B", UserTurnStatus::Submitting),
            ]),
            expected
        );
    }
}

#[test]
fn user_snapshots_project_as_ordered_native_pairs_without_rereading() {
    let mut turns = Vec::new();
    let mut expected = Vec::new();
    for (index, status) in [
        UserTurnStatus::Done,
        UserTurnStatus::Submitting,
        UserTurnStatus::Submitting,
        UserTurnStatus::Pending,
        UserTurnStatus::Materializing,
        UserTurnStatus::Ready,
    ]
    .into_iter()
    .enumerate()
    {
        // These paths do not exist; projection must use stored output verbatim.
        let text = format!("use @missing-{index}.txt");
        let Turn::User(mut user) = user_turn(&text, status) else {
            unreachable!()
        };
        if matches!(status, UserTurnStatus::Done | UserTurnStatus::Submitting) {
            expected.push(PromptTurn::User { content: text });
        }
        for sequence in 0..2 {
            let call_id = format!("synthetic-{index}-{sequence}");
            let input =
                format!(r#"{{"path":"missing-{index}-{sequence}.txt","offset":1,"limit":2000}}"#);
            let output = format!("stored snapshot {index}-{sequence}\n{}", "x".repeat(25_000));
            user.tool_items_mut_for_test().push_back(Arc::new(
                ToolItem::fixture(
                    "read",
                    input.clone(),
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        output.clone(),
                    )),
                )
                .with_origin(ToolItemOrigin::user_context(call_id.clone())),
            ));
            if matches!(status, UserTurnStatus::Done | UserTurnStatus::Submitting) {
                expected.push(PromptTurn::ToolCall {
                    call_id: call_id.clone(),
                    name: "read".to_string(),
                    arguments: input,
                });
                expected.push(PromptTurn::ToolOutput { call_id, output });
            }
        }
        turns.push(Turn::User(user));
    }
    let session = Session::with_turns_for_test(turns);
    let serialized = serde_json::to_string(&session).unwrap();
    let resumed = Session::from_json_for_test(&serialized).unwrap();
    assert_eq!(prompt_turns_for_pending_call(&session), expected);
    assert_eq!(prompt_turns_for_pending_call(&resumed), expected);
}

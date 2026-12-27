use super::*;
use crate::agent::types::apply_decider;

#[test]
fn skill_request_round_trips_and_legacy_items_remain_unchanged() {
    let legacy = serde_json::json!({"text":"hello"});
    let item: UserItem = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(item).unwrap(), legacy);
    let requested = serde_json::json!({"text":"/review @src", "skill_request":{"name":"review", "arguments":"@src"}});
    let item: UserItem = serde_json::from_value(requested.clone()).unwrap();
    assert_eq!(serde_json::to_value(item).unwrap(), requested);
}

#[test]
fn user_skill_results_attach_and_replay_without_catalog() {
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("/review @src"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn)).unwrap();
    let mut skill = user_read_tool_item("skill_1");
    skill.name = "skill".into();
    skill.input = r#"{"name":"review","arguments":"@src"}"#.into();
    apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(turn, vec![skill])
    })
    .unwrap();
    session.assert_round_trips_for_test();
    let replay = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    assert_eq!(session.turns(), replay.turns());
}

#[test]
fn user_skill_results_reject_invalid_ownership_status_and_correlation() {
    for variant in 0..3 {
        let mut session = Session::default();
        let turn = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new("/review"))
        })
        .unwrap();
        apply_decider(&mut session, |s| s.start_user_turn_materialization(turn)).unwrap();
        let mut tool = user_read_tool_item("skill_1");
        tool.name = "skill".into();
        match variant {
            0 => tool.origin = ToolItemOrigin::provider("provider", "skill_1"),
            // A settled-but-not-Completed result: `ToolItemLifecycle`
            // (miso-0ff.27) no longer lets a `status` tag disagree with the
            // actual result it carries, so "Failed instead of Completed" is
            // now exercised via a genuine `Failed` result rather than a
            // status field poked independently of its output.
            1 => {
                tool.lifecycle = tool
                    .lifecycle
                    .settled(crate::miso_core::tool::ToolResult::from_execution(
                        Err(crate::miso_core::tool::ToolError::failure(
                            "test_failure",
                            "boom",
                        )),
                        true,
                    ))
                    .unwrap();
            }
            // A still-open lifecycle (no result yet) is likewise invalid for
            // a user-owned snapshot, for the same reason `output = None`
            // used to be: `is_user_context_result` requires a settled
            // `Completed` result.
            _ => tool.lifecycle = ToolLifecycle::pending(),
        }
        assert_eq!(
            apply_decider(&mut session, |s| s
                .attach_user_turn_snapshots(turn, vec![tool])),
            Err(UserTurnUpdateError::InvalidUserSnapshot)
        );
    }
}

#[test]
fn skill_messages_preserve_requests_on_initial_and_steering_items() {
    let request = SkillRequest {
        name: "review".into(),
        arguments: "@src".into(),
    };
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::with_skill("/review @src", request.clone()))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(
            turn,
            UserMessage::with_skill("/skill:review @src", request.clone()),
        )
    })
    .unwrap();
    let Turn::User(user) = &*session.turns[0] else {
        panic!("expected user turn");
    };
    assert_eq!(user.items()[0].text(), "/review @src");
    assert_eq!(user.items()[1].text(), "/skill:review @src");
    assert!(
        user.items()
            .iter()
            .all(|item| item.skill_request() == Some(&request))
    );
}

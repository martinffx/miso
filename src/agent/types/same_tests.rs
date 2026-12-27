//! `Same` for a Session: a clone is the same, and a change to any one field is not.

use super::*;
use crate::agent::protocol::{AgentError, PreparationFailure, PreparationFailureReason};
use crate::agent::todo::{TodoItem, TodoStatus};
use crate::agent::types::{apply_certain_decider, apply_decider};
use crate::agent::types::{apply_model, apply_reasoning_effort, apply_settings};
use crate::config::McpProblem;
use crate::identity::Same;
use crate::miso_core::tool::context::ToolProgress;

fn root() -> Session {
    Session::default()
}

/// A root whose stored Model ID already follows its settings, as a new root does.
/// The first model write to a `root()` stamps that ID, which is a change; later ones are not.
fn stamped_root() -> Session {
    Session::with_settings(CallSettings::default())
}

fn child(parent: &Session) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "assignment".into(),
            },
            "label".into(),
        ),
    )
}

fn todo(content: &str) -> TodoItem {
    TodoItem {
        content: content.into(),
        status: TodoStatus::Todo,
    }
}

/// A root whose live maps hold entries, so imbl's `remove` and `retain` reach `make_mut` unless
/// the mutator guards them. On an empty map they return first, and a missing guard goes unseen.
fn with_live_entries() -> Session {
    let mut busy = root();
    busy.live_mut().set_tool_progress(
        ItemId::new_v4(),
        ToolProgress {
            started_at: None,
            text: "p".into(),
            data: None,
        },
    );
    busy
}

type Edit = Box<dyn FnOnce(&mut Session)>;

fn changed(edit: impl FnOnce(&mut Session)) -> (Session, Session) {
    let before = root();
    let mut after = before.clone();
    edit(&mut after);
    (before, after)
}

#[test]
fn a_session_and_its_clone_are_same() {
    let mut session = root();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hi"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.replace_todos(vec![todo("a")])).unwrap();
    let child = child(&session);
    session.live_mut().put_child(child);
    session.live_mut().set_mode("plan");
    session.live_mut().set_error(AgentError::Config("x".into()));
    assert!(session.same(&session.clone()));
}

#[test]
fn changing_any_single_field_makes_the_pair_not_same() {
    let rule =
        crate::agent::shell_permissions::PermissionRule::try_from("make *".to_owned()).unwrap();
    let cases: Vec<(&str, Edit)> = vec![
        (
            "kind",
            Box::new(move |s| apply_decider(s, |s| s.add_shell_rules(&[rule])).unwrap()),
        ),
        (
            "kind.model (the stored Model ID alone)",
            Box::new(|s| {
                let SessionKind::Root { model, .. } = &mut s.kind else {
                    unreachable!("root() is a root");
                };
                *model = Some("openai/stored-only".parse().unwrap());
            }),
        ),
        (
            "kind.auto_approval",
            Box::new(|s| apply_decider(s, |s| s.set_auto_approval(true)).unwrap()),
        ),
        (
            "todos",
            Box::new(|s| apply_decider(s, |s| s.replace_todos(vec![todo("a")])).unwrap()),
        ),
        (
            "turns",
            Box::new(|s| {
                apply_decider(s, |s| s.create_pending_user_turn(UserMessage::new("hi"))).unwrap();
            }),
        ),
        (
            "pending_restorations",
            Box::new(|s| {
                s.intake
                    .restorations_mut_for_test()
                    .push_back(RestoredUserTurn {
                        turn_id: TurnId::new_v4(),
                        items: vec![],
                    })
            }),
        ),
        (
            "settings.model",
            Box::new(|s| apply_model(s, "openai/other".parse().unwrap())),
        ),
        (
            "settings.reasoning_effort",
            Box::new(|s| {
                apply_settings(
                    s,
                    CallSettings {
                        reasoning_effort: Some(Effort::High),
                        ..s.settings().clone()
                    },
                )
            }),
        ),
        (
            "accumulation",
            Box::new(|s| {
                apply_certain_decider(s, |x| x.reopen_accumulation(TurnId::new_v4()));
            }),
        ),
        ("live.mode", Box::new(|s| s.live_mut().set_mode("plan"))),
        (
            "live.config",
            Box::new(|s| s.live_mut().set_config(live::test_config_state())),
        ),
        (
            "live.mcp",
            Box::new(|s| {
                s.live_mut().set_mcp(Arc::new(McpState {
                    servers: Vec::new(),
                    problems: vec![McpProblem {
                        label: "bad".into(),
                        reason: "why".into(),
                    }],
                }))
            }),
        ),
        (
            "live.error",
            Box::new(|s| s.live_mut().set_error(AgentError::Config("x".into()))),
        ),
        (
            "live.preparation_failures",
            Box::new(|s| {
                s.live_mut().set_preparation_failures(
                    Uuid::nil(),
                    vec![PreparationFailure {
                        token: "t".into(),
                        reason: PreparationFailureReason::MissingFile,
                    }],
                )
            }),
        ),
        (
            "live.tool_progress",
            Box::new(|s| {
                s.live_mut().set_tool_progress(
                    ItemId::new_v4(),
                    ToolProgress {
                        started_at: None,
                        text: "p".into(),
                        data: None,
                    },
                )
            }),
        ),
        (
            "live.children",
            Box::new(|s| {
                let c = child(s);
                s.live_mut().put_child(c)
            }),
        ),
    ];
    for (field, edit) in cases {
        let (before, after) = changed(edit);
        assert!(!before.same(&after), "{field} changed but reads as same");
        assert!(!after.same(&before), "{field} changed but reads as same");
    }
}

#[test]
fn a_session_with_another_id_is_not_same() {
    assert!(!root().same(&root()));
}

#[test]
fn a_delegated_kind_is_not_the_same_as_a_root() {
    let parent = root();
    let delegated = child(&parent);
    assert!(!parent.same(&delegated));
    assert!(delegated.same(&delegated.clone()));
}

#[test]
fn equal_inline_sized_vectors_are_same_and_differing_ones_are_not() {
    let mut first = root();
    apply_decider(&mut first, |s| {
        s.create_pending_user_turn(UserMessage::new("hi"))
    })
    .unwrap();
    // A rebuilt vector shares no allocation with the original, but holds the same turns.
    let mut rebuilt = first.clone();
    rebuilt.turns = first.turns.iter().cloned().collect();
    assert!(first.turns.is_inline());
    assert!(first.same(&rebuilt));

    // The same text in a new turn is a different turn, so the pair reads as changed.
    rebuilt.turns = [Arc::new(first.turns[0].as_ref().clone())]
        .into_iter()
        .collect();
    assert!(!first.same(&rebuilt));
}

#[test]
fn children_compare_recursively() {
    let mut parent = root();
    let first = child(&parent);
    parent.live_mut().put_child(first.clone());
    let unchanged = parent.clone();
    assert!(parent.same(&unchanged));

    let mut edited = first;
    edited.live_mut().set_mode("plan");
    let mut after = parent.clone();
    after.live_mut().put_child(edited);
    assert!(!parent.same(&after));
}

/// A Session streaming one pending provider tool call `fc_1`/`call_1`.
fn with_pending_tool() -> (Session, ItemId) {
    let mut session = root();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{}")
    })
    .unwrap();
    (session, id)
}

fn with_running_tool() -> (Session, ItemId) {
    let (mut session, id) = with_pending_tool();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            id,
            crate::miso_core::tool::GateRequest::new(serde_json::json!({})),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    (session, id)
}

fn with_user_turn(ready: bool) -> (Session, TurnId) {
    let mut session = root();
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hi"))
    })
    .unwrap();
    if ready {
        apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap();
    }
    (session, id)
}

fn settled_child() -> Session {
    let mut child = child(&root());
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Failed {
            error: "boom".into(),
            incomplete_response: String::new(),
        })
    })
    .unwrap();
    child
}

#[test]
fn a_mutator_that_rejects_or_ignores_its_input_leaves_the_session_same() {
    let rule =
        crate::agent::shell_permissions::PermissionRule::try_from("make *".to_owned()).unwrap();
    let mut with_rule = root();
    apply_decider(&mut with_rule, |s| {
        s.add_shell_rules(std::slice::from_ref(&rule))
    })
    .unwrap();
    let mut with_todo = root();
    apply_decider(&mut with_todo, |s| s.replace_todos(vec![todo("a")])).unwrap();
    let mut with_restoration = root();
    for _ in 0..2 {
        with_restoration
            .intake
            .restorations_mut_for_test()
            .push_back(RestoredUserTurn {
                turn_id: TurnId::new_v4(),
                items: vec![],
            });
    }
    // Past the inline capacity, `retain` copies on write unless the mutator guards it.
    assert!(!with_restoration.pending_restorations().is_inline());
    let mut with_reasoning = root();
    apply_start_assistant_turn(&mut with_reasoning).unwrap();
    apply_start_reasoning(&mut with_reasoning, Some("rs_1".into())).unwrap();
    let (pending_tool, pending_id) = with_pending_tool();
    let (running_tool, running_id) = with_running_tool();
    let (pending_user, pending_user_id) = with_user_turn(false);
    let (ready_user, ready_user_id) = with_user_turn(true);
    let (mut materializing, materializing_id) = with_user_turn(false);
    apply_decider(&mut materializing, |s| {
        s.start_user_turn_materialization(materializing_id)
    })
    .unwrap();
    let materializing_again = materializing.clone();
    let (mut submitting_user, _) = with_user_turn(true);
    apply_certain_decider(&mut submitting_user, |s| s.select_ready_user_turns());
    let mut submitting_with_ready = submitting_user.clone();
    let queued = apply_decider(&mut submitting_with_ready, |s| {
        s.create_pending_user_turn(UserMessage::new("next"))
    })
    .unwrap();
    apply_decider(&mut submitting_with_ready, |s| {
        s.mark_user_turn_ready(queued)
    })
    .unwrap();
    let mut parent_with_child = root();
    let settled = settled_child();
    parent_with_child.live_mut().put_child(settled.clone());
    let unrelated = TurnId::new_v4();
    let config = live::test_config_state();
    let mut with_config = stamped_root();
    with_config.live_mut().set_config(config.clone());
    let mut with_mcp = root();
    with_mcp.live_mut().set_mcp(Arc::new(McpState::default()));
    let model = stamped_root().settings().model.clone();
    let settings = stamped_root().settings().clone();
    let cancelled = || {
        crate::miso_core::tool::ToolResult::from_execution(
            Err(crate::miso_core::tool::ToolError::cancelled()),
            false,
        )
    };
    let completed =
        || crate::miso_core::tool::ToolResult::from_execution(Ok("out".to_string().into()), false);

    type Reject = Box<dyn FnOnce(&mut Session)>;
    let cases: Vec<(&str, Session, Reject)> = vec![
        (
            "duplicate call id",
            pending_tool.clone(),
            Box::new(|s| {
                assert!(
                    apply_decider(s, |s| s
                        .append_provider_tool_call("fc_2", "call_1", "read", "{}"))
                    .is_err()
                )
            }),
        ),
        (
            "empty provider item id",
            pending_tool.clone(),
            Box::new(|s| {
                assert!(
                    apply_decider(s, |s| s
                        .append_provider_tool_call("", "call_2", "read", "{}"))
                    .is_err()
                )
            }),
        ),
        (
            "duplicate provider item id",
            pending_tool.clone(),
            Box::new(|s| {
                assert!(
                    apply_decider(s, |s| s
                        .append_provider_tool_call("fc_1", "call_2", "read", "{}"))
                    .is_err()
                )
            }),
        ),
        (
            "start a running tool",
            running_tool.clone(),
            Box::new(move |s| {
                assert!(apply_decider(s, |s| s.start_provider_tool_item(running_id)).is_err())
            }),
        ),
        (
            "start a pending tool",
            pending_tool.clone(),
            Box::new(move |s| {
                assert!(apply_decider(s, |s| s.start_provider_tool_item(pending_id)).is_err())
            }),
        ),
        (
            "approve a pending tool",
            pending_tool.clone(),
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |s| s
                        .approve_provider_tool(pending_id, Approver::Manual { note: None }))
                    .is_err()
                )
            }),
        ),
        (
            "settle a pending tool as completed",
            pending_tool.clone(),
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |s| s.settle_provider_tool(pending_id, completed())).is_err()
                )
            }),
        ),
        (
            "settle a running tool as cancelled",
            running_tool.clone(),
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |s| s.settle_provider_tool(running_id, cancelled())).is_err()
                )
            }),
        ),
        (
            "ask a non-question tool",
            pending_tool.clone(),
            Box::new(move |s| {
                assert!(apply_decider(s, |s| s.ask_provider_question(pending_id)).is_err())
            }),
        ),
        (
            "set input of a running tool",
            running_tool.clone(),
            Box::new(|s| {
                assert!(
                    apply_decider(s, |s| s
                        .set_provider_tool_item_input_by_provider_item_id("fc_1", "{}"))
                    .is_err()
                )
            }),
        ),
        (
            "complete a running tool",
            running_tool.clone(),
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |s| s
                        .complete_tool_item(running_id, UserMessage::new("x")))
                    .is_err()
                )
            }),
        ),
        (
            "start a running reasoning item again",
            with_reasoning.clone(),
            Box::new(|s| apply_start_reasoning(s, Some("rs_1".into())).unwrap()),
        ),
        (
            "start materializing a materializing user turn",
            materializing,
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |s| s.start_user_turn_materialization(materializing_id))
                        .is_err()
                );
            }),
        ),
        (
            "mark a ready user turn ready",
            ready_user.clone(),
            Box::new(move |s| {
                assert!(apply_decider(s, |s| s.mark_user_turn_ready(ready_user_id)).is_err())
            }),
        ),
        (
            "attach snapshots to a pending user turn",
            pending_user.clone(),
            Box::new(move |s| {
                let snapshot = ToolItem::fixture(
                    "read",
                    "{}",
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "done".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::user_context("read_1".to_string()));
                assert!(
                    apply_decider(s, |s| s
                        .attach_user_turn_snapshots(pending_user_id, vec![snapshot]))
                    .is_err()
                )
            }),
        ),
        (
            "reject a ready user turn",
            ready_user.clone(),
            Box::new(move |s| {
                assert!(apply_decider(s, |x| x.reject_user_turn(ready_user_id)).is_err())
            }),
        ),
        (
            "finish a stale submitting batch",
            submitting_user.clone(),
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |x| x.mark_submitting_user_turns_done(&[unrelated])).is_err()
                )
            }),
        ),
        (
            "revert a stale submitting batch",
            submitting_user.clone(),
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |x| x.revert_submitting_user_turns_to_ready(&[unrelated]))
                        .is_err()
                )
            }),
        ),
        (
            "select ready user turns while one is submitting",
            submitting_with_ready,
            Box::new(|s| {
                assert!(apply_certain_decider(s, |x| x.select_ready_user_turns()).is_empty())
            }),
        ),
        (
            "select ready user turns with none ready",
            pending_user.clone(),
            Box::new(|s| {
                assert!(apply_certain_decider(s, |x| x.select_ready_user_turns()).is_empty())
            }),
        ),
        (
            "create a second pending user turn",
            pending_user.clone(),
            Box::new(|s| {
                assert!(
                    apply_decider(s, |x| x.create_pending_user_turn(UserMessage::new("two")))
                        .is_err()
                )
            }),
        ),
        (
            "attach snapshots sharing a call id",
            materializing_again,
            Box::new(move |s| {
                let snapshots = vec![
                    super::tests::user_read_tool_item("read_1"),
                    super::tests::user_read_tool_item("read_1"),
                ];
                assert!(
                    apply_decider(s, |x| x
                        .attach_user_turn_snapshots(materializing_id, snapshots))
                    .is_err()
                )
            }),
        ),
        (
            "recover submitting user turns with none submitting",
            root(),
            Box::new(|s| {
                apply_certain_decider(s, |x| x.recover_submitting_user_turns());
            }),
        ),
        (
            "recover materializing user turns with none materializing",
            pending_user.clone(),
            Box::new(|s| {
                assert!(
                    apply_certain_decider(s, |x| x.recover_materializing_user_turns()).is_empty()
                )
            }),
        ),
        (
            "append to a closed user turn",
            {
                let mut submitting = ready_user.clone();
                apply_certain_decider(&mut submitting, |s| s.select_ready_user_turns());
                submitting
            },
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |s| s
                        .append_to_user_turn(ready_user_id, UserMessage::new("more")))
                    .is_err()
                )
            }),
        ),
        (
            "append to an unknown user turn",
            pending_user,
            Box::new(move |s| {
                assert!(
                    apply_decider(s, |s| s
                        .append_to_user_turn(unrelated, UserMessage::new("more")))
                    .is_err()
                )
            }),
        ),
        (
            "settle an already settled delegation",
            settled.clone(),
            Box::new(|s| {
                assert!(
                    apply_decider(s, |s| s.settle_delegation(RunOutcome::Failed {
                        error: "again".into(),
                        incomplete_response: String::new(),
                    }))
                    .is_err()
                )
            }),
        ),
        (
            "replace todos with the same todos",
            with_todo,
            Box::new(|s| apply_decider(s, |s| s.replace_todos(vec![todo("a")])).unwrap()),
        ),
        (
            "add a rule already present",
            with_rule,
            Box::new(move |s| apply_decider(s, |s| s.add_shell_rules(&[rule])).unwrap()),
        ),
        (
            "set auto_approval when already disabled",
            root(),
            Box::new(|s| apply_decider(s, |s| s.set_auto_approval(false)).unwrap()),
        ),
        (
            "set auto_approval when already enabled",
            {
                let mut enabled = root();
                apply_decider(&mut enabled, |s| s.set_auto_approval(true)).unwrap();
                enabled
            },
            Box::new(|s| apply_decider(s, |s| s.set_auto_approval(true)).unwrap()),
        ),
        (
            "set auto_approval on a delegated session",
            child(&root()),
            Box::new(|s| assert!(apply_decider(s, |s| s.set_auto_approval(true)).is_err())),
        ),
        (
            "set the same model",
            stamped_root(),
            Box::new(move |s| apply_model(s, model)),
        ),
        (
            "set the same config",
            with_config,
            Box::new(move |s| s.live_mut().set_config(config)),
        ),
        (
            "set an equal mcp state",
            with_mcp,
            Box::new(|s| s.live_mut().set_mcp(Arc::new(McpState::default()))),
        ),
        (
            "set the same reasoning effort",
            stamped_root(),
            Box::new(|s| apply_reasoning_effort(s, None)),
        ),
        (
            "replace the settings with the same settings",
            stamped_root(),
            Box::new(move |s| apply_settings(s, settings)),
        ),
        (
            "acknowledge a restoration that is not pending",
            with_restoration,
            Box::new(move |s| {
                apply_certain_decider(s, |s| s.acknowledge_restorations(&[unrelated]))
            }),
        ),
        (
            "an empty reasoning summary delta on a running item",
            with_reasoning.clone(),
            Box::new(|s| apply_reasoning_summary(s, Some("rs_1".into()), "").unwrap()),
        ),
        (
            "prune absent tool progress",
            with_live_entries(),
            Box::new(|s| s.live_mut().prune_tool_progress(ItemId::new_v4())),
        ),
        (
            "clear empty tool progress",
            root(),
            Box::new(|s| s.live_mut().clear_tool_progress()),
        ),
        (
            "clear the submit outcome when there is none",
            root(),
            Box::new(|s| {
                *s = s.apply_live(&LiveChange::Error(None)).apply_live(
                    &LiveChange::PreparationFailed {
                        submission_id: Uuid::new_v4(),
                        failures: Vec::new(),
                    },
                )
            }),
        ),
        (
            "fail an unknown child",
            parent_with_child.clone(),
            Box::new(|s| {
                s.live_mut()
                    .fail_child(Uuid::new_v4(), AgentError::Config("x".into()))
            }),
        ),
        (
            "a late running version of a settled child",
            parent_with_child.clone(),
            Box::new(move |s| {
                let id = s.live().children()[0].1.id();
                let mut stale = Session::delegated(
                    Default::default(),
                    s.live().children()[0]
                        .1
                        .delegation()
                        .unwrap()
                        .clone()
                        .with_outcome(None),
                );
                stale.set_id_for_test(id);
                s.live_mut().put_child(stale);
            }),
        ),
        (
            "put back the same child",
            parent_with_child,
            Box::new(move |s| s.live_mut().put_child(settled)),
        ),
    ];
    for (name, before, reject) in cases {
        let mut after = before.clone();
        reject(&mut after);
        assert!(before.same(&after), "{name} changed the Session");
    }
}

#[test]
fn an_empty_response_delta_leaves_the_session_same_and_adds_no_item() {
    let item_count = |session: &Session| match session.turns().last().map(|turn| &**turn) {
        Some(Turn::Assistant(assistant)) => assistant.items().len(),
        _ => 0,
    };
    let (after_tool, _) = with_pending_tool();
    let mut after_reasoning = root();
    apply_start_assistant_turn(&mut after_reasoning).unwrap();
    apply_start_reasoning(&mut after_reasoning, Some("rs_1".into())).unwrap();
    let mut no_item = root();
    apply_start_assistant_turn(&mut no_item).unwrap();

    for mut session in [after_tool, after_reasoning, no_item] {
        let before = session.clone();
        let items = item_count(&session);
        apply_response_text(&mut session, "").unwrap();
        assert!(session.same(&before));
        assert_eq!(item_count(&session), items);
    }
}

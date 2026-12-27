use super::*;
use crate::types::apply_certain_decider;

#[test]
fn skill_projection_references_unchanged_bodies_across_origins_with_current_arguments() {
    let turns = vec![
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "first", false),
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "second", true),
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY B", "third", false),
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "fourth", true),
        skill_snapshot("review", "/other/review", "UNIQUE BODY A", "fifth", false),
        skill_snapshot("other", "/deleted/review", "UNIQUE BODY A", "sixth", true),
    ];
    let session = Session::with_turns_for_test(turns);
    let original = serde_json::to_string(&session).unwrap();
    let projection = prompt_turns_for_pending_call(&session);
    let outputs: Vec<_> = projection
        .iter()
        .filter_map(|p| match p {
            PromptTurn::ToolOutput { output, .. } => Some(output),
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 6);
    assert!(outputs[0].contains("UNIQUE BODY A"));
    assert!(!outputs[1].contains("UNIQUE BODY A"));
    assert!(outputs[1].contains("previously loaded"));
    assert!(outputs[1].contains("second"));
    assert!(outputs[2].contains("UNIQUE BODY B"));
    assert!(
        outputs[3..]
            .iter()
            .all(|output| output.contains("UNIQUE BODY A"))
    );
    assert_eq!(
        projection
            .iter()
            .filter(|p| matches!(p, PromptTurn::ToolCall { .. }))
            .count(),
        6
    );
    assert_eq!(serde_json::to_string(&session).unwrap(), original);
    // A projection with no predecessor must include its first body in full.
    assert!(projected_outputs(vec![(*session.turns()[1]).clone()])[0].contains("UNIQUE BODY A"));
    // No serde replay here: this fixture deliberately places user-context
    // tool items in assistant turns to exercise cross-origin dedup, which is
    // not a legal stored Session and is rejected at `Session`'s parse boundary.
}

#[test]
fn unprojected_skill_predecessors_do_not_suppress_body() {
    for status in [
        UserTurnStatus::Pending,
        UserTurnStatus::Ready,
        UserTurnStatus::Materializing,
    ] {
        let mut first = skill_snapshot("review", "/review", "body", "", false);
        let Turn::User(user) = &mut first else {
            unreachable!()
        };
        user.set_status_for_test(status);
        let outputs = projected_outputs(vec![
            first,
            skill_snapshot("review", "/review", "body", "", true),
        ]);
        assert_eq!(outputs.len(), 1);
        assert!(outputs[0].starts_with("body"));
    }
}

#[test]
fn child_results_are_attributed_input_only_after_selection() {
    use crate::types::{DelegatedResultTurn, ResultAttribution, ResultDeliveryState, RunOutcome};
    let full_answer =
        "First finding\nSecond finding\nThird finding\nFourth finding\nFinal recommendation";
    let result = Turn::DelegatedResult(DelegatedResultTurn::for_test(
        Uuid::new_v4(),
        Utc::now(),
        ResultAttribution {
            child_session_id: Uuid::new_v4(),
            definition: "general".into(),
            color: Some(crate::types::AgentColor::Purple),
            label: "Inspector".into(),
            assignment_number: 2,
            outcome: RunOutcome::Failed {
                error: "lost connection".into(),
                incomplete_response: full_answer.into(),
            },
            delivery: ResultDeliveryState::Pending,
        },
    ));
    let mut session = Session::with_turns_for_test(vec![result]);
    assert!(prompt_turns_for_pending_call(&session).is_empty());
    apply_certain_decider(&mut session, |s| s.select_child_results(true));
    let projected = prompt_turns_for_pending_call(&session);
    assert!(
        matches!(&projected[..], [PromptTurn::User { content }] if content.contains("Inspector") && content.contains("assignment 2") && content.contains("lost connection") && content.contains(&serde_json::to_string(full_answer).unwrap()) && content.contains("Failed"))
    );
}

/// Prompt caching needs the same bytes on every call, so a replayed output keeps the key order
/// it was first sent with.
#[test]
fn a_replayed_session_projects_the_same_tool_output_bytes() {
    let turn = skill_snapshot("review", "/review", "body", "focus", false);
    let session = Session::with_turns_for_test(vec![turn]);
    let replayed = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    assert_eq!(
        prompt_turns_for_pending_call(&replayed),
        prompt_turns_for_pending_call(&session)
    );
}

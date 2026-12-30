use super::*;
use serde_json::json;

#[test]
fn plan_decisions_keep_a_plain_wire_form() {
    for (decision, wire) in [
        (
            PlanDecision::Approve {
                context: BuildContext::Keep,
                note: None,
            },
            json!({"Approve": {"context": "Keep", "note": null}}),
        ),
        (
            PlanDecision::Approve {
                context: BuildContext::Clear,
                note: Some(note("small steps")),
            },
            json!({"Approve": {"context": "Clear", "note": "small steps"}}),
        ),
        (
            PlanDecision::Revise(note("split")),
            json!({"Revise": "split"}),
        ),
        (PlanDecision::Refresh, json!("Refresh")),
        (PlanDecision::Dismiss, json!("Dismiss")),
    ] {
        assert_eq!(serde_json::to_value(&decision).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<PlanDecision>(wire).unwrap(),
            decision
        );
    }
}

fn note(text: &str) -> ApprovalNote {
    ApprovalNote::parse(text).unwrap()
}

fn plan(note: Option<ApprovalNote>) -> ApprovedPlan {
    ApprovedPlan {
        path: "/p.md".into(),
        markdown: "# Plan".into(),
        note,
    }
}

#[test]
fn a_stored_note_that_does_not_parse_loads_as_no_note() {
    let long = "a".repeat(crate::input_limits::MAX_USER_INPUT_CHARS + 1);
    for stored in [None, Some(""), Some(" \n\t"), Some(long.as_str())] {
        let mut line = json!({"path": "/p.md", "markdown": "# Plan"});
        if let Some(stored) = stored {
            line["note"] = stored.into();
        }
        assert_eq!(
            serde_json::from_value::<ApprovedPlan>(line).unwrap(),
            plan(None)
        );
    }
}

#[test]
fn a_plan_without_a_note_stores_and_says_none() {
    assert_eq!(
        serde_json::to_value(plan(None)).unwrap(),
        json!({"path": "/p.md", "markdown": "# Plan"})
    );
    assert_eq!(
        plan(None).instruction(),
        "Implement the approved plan at /p.md. The approved Markdown follows.\n\n# Plan"
    );
}

#[test]
fn the_note_follows_the_plan_under_its_own_heading() {
    let plan = plan(Some(note(" small steps\n")));
    assert_eq!(
        plan.instruction(),
        "Implement the approved plan at /p.md. The approved Markdown follows.\n\n# Plan\n\n\
         ## Note from the user\n\nsmall steps"
    );
    let line = serde_json::to_string(&plan).unwrap();
    assert_eq!(serde_json::from_str::<ApprovedPlan>(&line).unwrap(), plan);
}

#[test]
fn a_tool_output_carries_the_instruction_as_text_and_the_plan_for_display() {
    let plan = plan(None);
    let output = plan.clone().into_output();
    assert_eq!(output.text, plan.instruction());
    assert_eq!(ApprovedPlan::from_output(&output), Some(plan));
    assert_eq!(ApprovedPlan::from_output(&"text".to_owned().into()), None);
}

#[test]
fn a_revision_result_is_recognised_and_asks_for_a_read_first() {
    let result = PlanDecision::revision_result("split step 2");
    assert!(PlanDecision::is_revision_result(&result));
    assert!(result.contains("split step 2"));
    assert!(result.contains("Read the draft"));
    assert!(!PlanDecision::is_revision_result(
        "Implement the approved plan"
    ));
}

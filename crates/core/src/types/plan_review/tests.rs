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
                note: Some("small steps".into()),
            },
            json!({"Approve": {"context": "Clear", "note": "small steps"}}),
        ),
        (
            PlanDecision::Revise("split".into()),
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

#[test]
fn a_blank_note_is_no_note_and_is_not_stored() {
    for blank in [None, Some(String::new()), Some(" \n\t".into())] {
        let plan = ApprovedPlan::new("/p.md".into(), "# Plan".into(), blank);
        assert_eq!(plan.note, None);
        assert_eq!(
            serde_json::to_value(&plan).unwrap(),
            json!({"path": "/p.md", "markdown": "# Plan"})
        );
        assert_eq!(
            plan.instruction(),
            "Implement the approved plan at /p.md. The approved Markdown follows.\n\n# Plan"
        );
    }
}

#[test]
fn the_note_follows_the_plan_under_its_own_heading() {
    let plan = ApprovedPlan::new(
        "/p.md".into(),
        "# Plan".into(),
        Some(" small steps\n".into()),
    );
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
    let plan = ApprovedPlan::new("/p.md".into(), "# Plan".into(), None);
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

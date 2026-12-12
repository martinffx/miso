use super::*;

#[test]
fn request_advertises_runtime_definitions_from_projection() {
    let definition = crate::tool::ToolDefinition {
        name: "runtime_lookup".into(),
        description: "Look up a runtime resource".into(),
        parameters: serde_json::json!({"type":"object","properties":{"key":{"type":"string"}},"required":["key"]}),
        eligibility: crate::tool::ToolEligibility::AllModes,
        scope: crate::tool::ToolScope::AllSessions,
    };
    let prompt = projection("", Vec::new()).with_tool_definitions(vec![definition.clone()]);
    let request = build_request(&prompt, &CallSettings::default(), &test_policy());
    assert_eq!(request.tools.len(), 1);
    assert_eq!(request.tools[0].name, definition.name);
    assert_eq!(request.tools[0].parameters, definition.parameters);
}

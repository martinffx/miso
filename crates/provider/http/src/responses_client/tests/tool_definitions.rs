use super::*;

#[test]
fn request_advertises_runtime_definitions_from_projection() {
    let definition = miso_core::tool::ToolDefinition {
        name: "runtime_lookup".into(),
        description: "Look up a runtime resource".into(),
        parameters: serde_json::json!({"type":"object","properties":{"key":{"type":"string"}},"required":["key"]}),
        eligibility: miso_core::tool::ToolEligibility::AllModes,
        scope: miso_core::tool::ToolScope::AllSessions,
    };
    let prompt = projection("", Vec::new()).with_tool_definitions(vec![definition.clone()]);
    let request = build_request(&prompt, &CallSettings::default(), &test_policy());
    assert_eq!(request.tools.len(), 1);
    assert_eq!(request.tools[0].name, definition.name);
    assert_eq!(request.tools[0].parameters, definition.parameters);
}

#[test]
fn request_sends_strict_false_so_optional_arguments_stay_optional() {
    // OpenAI's Responses API tries strict validation when `strict` is omitted, which would make
    // optional arguments of a schema such as an MCP tool's required.
    let prompt = projection("", Vec::new());
    let request = build_request(&prompt, &CallSettings::default(), &test_policy());
    assert!(!request.tools.is_empty());
    let body = serde_json::to_value(&request).unwrap();
    for tool in body["tools"].as_array().unwrap() {
        assert_eq!(tool["strict"], false, "{tool}");
    }
}

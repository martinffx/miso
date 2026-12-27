//! The `shell` tool's contract as a request advertises it.

use crate::agent::projection::PromptProjection;
use crate::agent::types::CallSettings;
use crate::prompt::SystemContext;
use crate::tool::ToolDefinition;
use miso_provider_http::test_support::responses_body;

fn projection(tools: Vec<ToolDefinition>) -> PromptProjection {
    PromptProjection::new(SystemContext::from_prompt_body(""), Vec::new())
        .with_tool_definitions(tools)
}

#[test]
fn shared_request_builder_uses_the_shell_tool_contract() {
    let body = responses_body(
        &projection(
            crate::agent::tools::test_registry()
                .definitions()
                .filter(|d| d.name == "shell")
                .cloned()
                .collect(),
        ),
        &CallSettings::default(),
    );
    let mut expected = crate::agent::shell::shell_tool_definition(
        &crate::project::ClientEnv::capture()
            .shell()
            .display()
            .to_string(),
    );
    expected["strict"] = false.into();

    assert_eq!(body["tools"][0], expected);
}

#[test]
fn shared_request_builder_uses_the_injected_shell() {
    let body = responses_body(
        &projection(
            crate::agent::tools::shell_tools(".".into(), "/opt/miso-shell".into())
                .iter()
                .map(|tool| tool.definition().clone())
                .collect(),
        ),
        &CallSettings::default(),
    );

    let description = body["tools"][0]["description"].as_str().unwrap();
    assert!(description.contains("/opt/miso-shell -c"));
}

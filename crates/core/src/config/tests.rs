use super::*;
use crate::identity::Same;
use std::io::Write;
use std::num::NonZeroU64;

const OPERATIONAL_DEFAULTS: &[(&str, usize)] = &[
    ("arguments_bytes", 1048576),
    ("calls_per_turn", 4096),
    ("concurrent_tools", 128),
    ("edit_source_bytes", 10485760),
    ("edit_result_bytes", 10485760),
    ("skill_source_bytes", 51200),
    ("materialization_output_bytes", 262144),
    ("read_source_bytes", 10485760),
    ("read_output_bytes", 51200),
    ("read_lines", 2000),
    ("read_line_chars", 2000),
    ("write_content_bytes", 1048576),
    ("shell_command_bytes", 4096),
    ("shell_default_timeout_ms", 120000),
    ("shell_max_timeout_ms", 600000),
    ("shell_drain_timeout_ms", 2000),
    ("shell_output_bytes", 4096),
    ("shell_live_output_bytes", 2048),
    ("shell_live_output_lines", 10),
    ("progress_queue_capacity", 16),
    ("progress_text_bytes", 2048),
    ("progress_data_bytes", 16384),
    ("scheduler_signal_capacity", 32),
    ("projection_tool_output_chars", 24000),
];

fn load_with_env(contents: &str, env: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_from_env(
        &path,
        |key| {
            env.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        },
        &ModelNames::default(),
    )
}

fn profile(name: &str) -> ProviderId {
    ProviderId::from_spelling(name).unwrap()
}

mod config_state;
mod cursor;
mod editing;
mod limits_and_defaults;
mod loading;
mod mcp;
mod mcp_json;
mod model_id;
mod permissions;
mod project_servers;
mod sandbox;
mod startup;
mod trust;

#[test]
fn claude_agent_model_ids_round_trip_for_each_alias() {
    for alias in ["opus", "sonnet", "haiku", "fable"] {
        let raw = format!("claude-agent/{alias}");
        let id: ModelId = raw.parse().unwrap();
        assert_eq!(id.provider().as_str(), "claude-agent");
        assert_eq!(id.model(), alias);
        assert_eq!(id.to_string(), raw);
    }
    assert!(ProviderKind::all(&ProviderTable::built_in()).contains(&ProviderKind::ClaudeAgent));
}

#[test]
fn a_providers_table_named_claude_agent_is_rejected_as_reserved() {
    let err = toml::from_str::<Config>(
        "[providers.claude-agent]\nurl = \"https://example.com/v1\"\nendpoint = \"responses\"\ncredential = \"EXAMPLE_KEY\"\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("reserved"), "{err}");
}

#[test]
fn a_profile_named_claude_agent_without_a_model_starts_on_a_full_model_id() {
    let config = load_with_env("provider = \"claude-agent\"", &[]).unwrap();
    assert_eq!(config.model.to_string(), "claude-agent/claude-opus-5-5");
}

#[test]
fn the_default_model_is_not_claude_agent() {
    assert_eq!(
        Config::default().model.to_string(),
        "openrouter/deepseek/deepseek-v4.1-flash-1214"
    );
}

#[test]
fn claude_code_prompt_defaults_to_true_and_can_be_turned_off() {
    assert!(Config::default().claude_code_prompt);
    assert!(load_with_env("", &[]).unwrap().claude_code_prompt);
    let off = load_with_env("claude_code_prompt = false", &[]).unwrap();
    assert!(!off.claude_code_prompt);
    assert!(load_with_env("claude_code_prompt = \"no\"", &[]).is_err());
}

#[test]
fn saving_another_setting_keeps_claude_code_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "claude_code_prompt = false\n").unwrap();
    save(
        &path,
        &Setting::Theme("dracula".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("claude_code_prompt = false"), "{text}");
    assert!(
        !Config::load_from_env(&path, |_| None, &ModelNames::default())
            .unwrap()
            .claude_code_prompt
    );
}

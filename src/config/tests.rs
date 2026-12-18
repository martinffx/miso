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
    Config::load_from_env(&path, |key| {
        env.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_string())
    })
}

mod config_state;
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

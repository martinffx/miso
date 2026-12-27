use super::*;
use crate::provider::CHAT_OWNED_BODY_FIELDS;
use crate::provider::RESPONSES_BODY_FIELDS;

#[test]
fn load_from_missing_file_returns_defaults() {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");

    let config = Config::load_from(&path, &ModelNames::default()).unwrap();

    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "deepseek/deepseek-v4.1-flash-1214")
    );
    assert_eq!(config.mode, "code");
    assert!(path.exists());
}

#[test]
fn load_from_valid_toml_parses_correctly() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    write!(
        tmpfile,
        r#"
provider = "openrouter"
model = "moonshotai/kimi-k2.6"
theme = "catppuccin"
log_level = "debug"
reasoning_effort = "high"
file_reference_git_timeout_ms = 1500
"#
    )
    .unwrap();

    let config = Config::load_from(tmpfile.path(), &ModelNames::default()).unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "moonshotai/kimi-k2.6")
    );
    assert_eq!(config.theme, "catppuccin");
    assert_eq!(config.log_level, "debug");
    assert_eq!(config.reasoning_effort, Some(Effort::High));
    assert_eq!(config.file_reference_git_timeout_ms, 1_500);
}

#[test]
fn load_from_parses_tool_limit_overrides() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    write!(
        tmpfile,
        r#"
        [tools.limits]
        arguments_bytes = 1024
        calls_per_turn = 8
        concurrent_tools = 2
        edit_source_bytes = 2048
        edit_result_bytes = 4096
        "#
    )
    .unwrap();

    let config = Config::load_from(tmpfile.path(), &ModelNames::default()).unwrap();

    assert_eq!(config.tools.limits.arguments_bytes.get(), 1024);
    assert_eq!(config.tools.limits.calls_per_turn.get(), 8);
    assert_eq!(config.tools.limits.concurrent_tools.get(), 2);
    assert_eq!(config.tools.limits.edit_source_bytes.get(), 2048);
    assert_eq!(config.tools.limits.edit_result_bytes.get(), 4096);
}

#[test]
fn partial_tool_limit_overrides_preserve_defaults() {
    let config: Config = toml::from_str(
        r#"
        [tools.limits]
        concurrent_tools = 2
        "#,
    )
    .unwrap();

    assert_eq!(config.tools.limits.arguments_bytes.get(), 1024 * 1024);
    assert_eq!(config.tools.limits.concurrent_tools.get(), 2);
    assert_eq!(
        config.tools.limits.edit_result_bytes.get(),
        10 * 1024 * 1024
    );
}

#[test]
fn tool_limits_must_be_positive() {
    // `NonZeroUsize` can no longer represent zero, so this is exercised via
    // TOML parsing (a `NonZeroUsize` rejection) rather than a struct literal followed by a runtime `validate()` call.
    for name in [
        "arguments_bytes",
        "calls_per_turn",
        "concurrent_tools",
        "edit_source_bytes",
        "edit_result_bytes",
    ] {
        let err = toml::from_str::<Config>(&format!("[tools.limits]\n{name} = 0")).unwrap_err();

        assert!(
            err.to_string().contains(&format!("{name} = 0")) && err.to_string().contains("nonzero"),
            "{name}: {err}"
        );
    }
}

#[test]
fn mode_plan_parses_as_startup_mode() {
    let toml_str = r#"mode = "plan""#;

    let config: Config = toml::from_str(toml_str).unwrap();

    assert_eq!(config.mode, "plan");
}

#[test]
fn load_from_invalid_toml_returns_error() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    write!(tmpfile, "not valid toml [[[[").unwrap();

    let result = Config::load_from(tmpfile.path(), &ModelNames::default());
    assert!(result.is_err());
    assert!(matches!(result.unwrap_err(), ConfigError::ParseError(_, _)));
}

#[test]
fn valid_config_string_parses_theme() {
    let toml_str = r#"theme = "catppuccin""#;
    let config: Config = toml::from_str(toml_str).unwrap();
    assert_eq!(config.theme, "catppuccin");
    assert_eq!(config.log_level, "info");
}

#[test]
fn valid_config_string_parses_log_level() {
    let toml_str = r#"log_level = "debug""#;
    let config: Config = toml::from_str(toml_str).unwrap();
    assert_eq!(config.log_level, "debug");
    assert_eq!(config.theme, "");
}

#[test]
fn valid_config_string_parses_both_fields() {
    let toml_str = "theme = \"catppuccin\"\nlog_level = \"trace\"";
    let config: Config = toml::from_str(toml_str).unwrap();
    assert_eq!(config.theme, "catppuccin");
    assert_eq!(config.log_level, "trace");
}

#[test]
fn malformed_toml_returns_error() {
    let malformed = "theme = not_a_valid_value";
    assert!(toml::from_str::<Config>(malformed).is_err());
}

#[test]
fn empty_config_returns_defaults() {
    let empty = "";
    let config: Config = toml::from_str(empty).unwrap_or_default();
    assert_eq!(config.theme, "");
    assert_eq!(config.log_level, "info");
    assert_eq!(config.model.provider(), profile("openrouter"));
    assert_eq!(config.mode, "code");
}

#[test]
fn load_from_missing_file_creates_default_config() {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");

    let config = Config::load_from(&path, &ModelNames::default()).unwrap();

    assert!(path.exists());
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(!contents.contains("provider ="));
    assert!(contents.contains("model = \"openrouter/deepseek/deepseek-v4.1-flash-1214\""));
    assert!(contents.contains("mode = \"code\""));
    assert!(contents.contains("file_reference_git_timeout_ms = 2000"));
    assert!(contents.contains("[tools.limits]"));
    assert!(contents.contains("arguments_bytes = 1048576"));
    assert!(!contents.contains("[providers."));
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "deepseek/deepseek-v4.1-flash-1214")
    );
    assert_eq!(config.mode, "code");
    assert!(!contents.contains("decision_model"));
    assert!(!contents.contains("auto_approval"));
}

#[test]
fn a_non_string_header_value_is_rejected_naming_the_key() {
    for value in ["7", "true", "[\"a\"]", "{ a = \"b\" }"] {
        let err = toml::from_str::<Config>(&format!(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nheaders = {{ gateway = {value} }}\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("providers.cf.headers.gateway"),
            "{value}: {err}"
        );
    }
}

#[test]
fn an_invalid_extra_header_name_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nheaders = { \"x api key\" = \"value\" }\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.headers.x api key"), "{err}");
}

#[test]
fn a_non_ascii_extra_header_value_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nheaders = { \"x-title\" = \"caf\u{e9}\" }\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.headers.x-title"), "{err}");
}

#[test]
fn a_newline_in_an_extra_header_value_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nheaders = { \"x-title\" = \"two\\nlines\" }\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.headers.x-title"), "{err}");
}

#[test]
fn each_chat_owned_body_key_is_rejected_naming_the_key() {
    for key in CHAT_OWNED_BODY_FIELDS {
        let err = toml::from_str::<Config>(&format!(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nbody = {{ {key} = \"x\" }}\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(&format!("providers.cf.body.{key}")),
            "{key}: {err}"
        );
    }
}

#[test]
fn each_responses_owned_body_key_is_rejected_naming_the_key() {
    for key in RESPONSES_BODY_FIELDS {
        let err = toml::from_str::<Config>(&format!(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\nbody = {{ {key} = \"x\" }}\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(&format!("providers.cf.body.{key}")),
            "{key}: {err}"
        );
    }
}

#[test]
fn previous_response_id_and_conversation_are_rejected_on_a_responses_profile() {
    for key in ["previous_response_id", "conversation"] {
        let err = toml::from_str::<Config>(&format!(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\nbody = {{ {key} = \"x\" }}\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(&format!("providers.cf.body.{key}")),
            "{key}: {err}"
        );
    }
}

#[test]
fn a_configured_provider_entry_parses_its_extra_body() {
    let config: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nbody = { reasoning_format = \"parsed\", n = 1, temperature = 0.5, include_reasoning = true, nested = { a = 1 } }\n",
    )
    .unwrap();
    let definition = config.providers.get(&profile("cf")).unwrap();
    assert_eq!(
        serde_json::Value::Object(definition.extra_body().clone()),
        serde_json::json!({
            "reasoning_format": "parsed",
            "n": 1,
            "temperature": 0.5,
            "include_reasoning": true,
            "nested": { "a": 1 }
        })
    );
}

#[test]
fn a_non_table_body_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nbody = \"parsed\"\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.body"), "{err}");
}

#[test]
fn a_non_table_headers_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nheaders = \"gateway\"\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.headers"), "{err}");
}

#[test]
fn a_configured_provider_entry_parses_its_extra_headers() {
    let config: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nheaders = { \"cf-aig-gateway-id\" = \"gw\", \"x-opencode-session\" = \"{session_id}\" }\n",
    )
    .unwrap();
    let definition = config.providers.get(&profile("cf")).unwrap();
    assert_eq!(
        definition.extra_headers(),
        [
            (
                "cf-aig-gateway-id".parse::<http::HeaderName>().unwrap(),
                http::HeaderValue::from_static("gw")
            ),
            (
                "x-opencode-session".parse::<http::HeaderName>().unwrap(),
                http::HeaderValue::from_static("{session_id}")
            ),
        ]
    );
    let debug = format!("{definition:?}");
    assert!(!debug.contains("gw"), "{debug}");
    assert!(!debug.contains("{session_id}"), "{debug}");
}

#[test]
fn a_valid_configured_provider_entry_loads() {
    let config: Config = toml::from_str(
        r#"
[providers.cf]
url = "https://gateway.example.com/v1/"
endpoint = "chat_completions"
credential = "CF_TOKEN"
credential_header = "x-api-key"
models_dev = ["cloudflare-ai-gateway"]
models = ["extra/model"]
headers = { "cf-aig-gateway-id" = "gw" }
body = { reasoning_format = "parsed" }
reasoning_field = "reasoning_content"
token_limit_field = "max_tokens"
stream_usage = false
"#,
    )
    .unwrap();
    let definition = config.providers.get(&profile("cf")).unwrap();
    assert_eq!(definition.base_url(), "https://gateway.example.com/v1");
    assert_eq!(
        definition.endpoint(),
        &crate::config::Endpoint::ChatCompletions {
            reasoning_field: Some(crate::provider::ReasoningField::ReasoningContent),
            token_limit_field: Some("max_tokens".to_string()),
            stream_usage: false,
        }
    );
    assert_eq!(
        definition.kind(),
        &ProviderDefinitionKind::Configured {
            credential: "CF_TOKEN".into(),
        }
    );
    assert_eq!(
        definition.credential_header(),
        &crate::config::CredentialHeader::Named("x-api-key".parse().unwrap())
    );
}

#[test]
fn reasoning_field_parses_on_a_chat_completions_profile() {
    let config: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nreasoning_field = \"reasoning\"\n",
    )
    .unwrap();
    let definition = config.providers.get(&profile("cf")).unwrap();
    assert_eq!(
        definition.endpoint(),
        &crate::config::Endpoint::ChatCompletions {
            reasoning_field: Some(crate::provider::ReasoningField::Reasoning),
            token_limit_field: None,
            stream_usage: true,
        }
    );
}

#[test]
fn token_limit_field_parses_on_a_chat_completions_profile() {
    let config: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\ntoken_limit_field = \"max_tokens\"\n",
    )
    .unwrap();
    let definition = config.providers.get(&profile("cf")).unwrap();
    assert_eq!(
        definition.endpoint(),
        &crate::config::Endpoint::ChatCompletions {
            reasoning_field: None,
            token_limit_field: Some("max_tokens".to_string()),
            stream_usage: true,
        }
    );
}

#[test]
fn stream_usage_parses_on_a_chat_completions_profile() {
    let defaulted: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();
    assert!(matches!(
        defaulted.providers.get(&profile("cf")).unwrap().endpoint(),
        crate::config::Endpoint::ChatCompletions {
            stream_usage: true,
            ..
        }
    ));
    let off: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nstream_usage = false\n",
    )
    .unwrap();
    assert!(matches!(
        off.providers.get(&profile("cf")).unwrap().endpoint(),
        crate::config::Endpoint::ChatCompletions {
            stream_usage: false,
            ..
        }
    ));
}

#[test]
fn a_misspelled_provider_switch_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nstream_usge = false\n",
    )
    .unwrap_err()
    .to_string();

    assert!(err.contains("providers.cf.stream_usge"), "{err}");
}

#[test]
fn an_unknown_key_in_an_override_table_is_rejected_naming_the_key() {
    for table in ["openai", "openrouter"] {
        let err = toml::from_str::<Config>(&format!(
            "[{table}]\nurl = \"https://proxy.example/v1\"\nproxey = true\n"
        ))
        .unwrap_err()
        .to_string();

        assert!(err.contains(&format!("{table}.proxey")), "{table}: {err}");
    }
}

#[test]
fn a_provider_name_with_a_slash_is_reported_by_provider_id() {
    let err = toml::from_str::<Config>(
        "[providers.\"acme/gateway\"]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap_err()
    .to_string();

    assert!(
        err.contains("provider name 'acme/gateway' must not contain '/'"),
        "{err}"
    );
}

#[test]
fn a_reasoning_field_other_than_the_known_names_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nreasoning_field = \"thoughts\"\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.reasoning_field"), "{err}");
}

#[test]
fn a_non_boolean_stream_usage_is_rejected_naming_the_key() {
    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nstream_usage = \"yes\"\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.stream_usage"), "{err}");
}

#[test]
fn each_chat_switch_is_rejected_on_a_responses_profile_naming_the_key() {
    for (key, value) in [
        ("reasoning_field", "\"reasoning\""),
        ("token_limit_field", "\"max_tokens\""),
        ("stream_usage", "false"),
    ] {
        let err = toml::from_str::<Config>(&format!(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n{key} = {value}\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(err.contains(&format!("providers.cf.{key}")), "{key}: {err}");
    }
}

#[test]
fn configured_profiles_parse_the_models_dev_mapping_and_extra_models() {
    let defaults: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();
    let defaulted = defaults.providers.get(&profile("cf")).unwrap();
    assert_eq!(defaulted.models_dev(), ["cf"]);
    assert!(defaulted.model_names(&ModelNames::default()).is_empty());

    let explicit: Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"cloudflare-ai-gateway\", \"cloudflare-workers-ai\"]\nmodels = [\"extra/model\"]\n",
    )
    .unwrap();
    let mapped = explicit.providers.get(&profile("cf")).unwrap();
    assert_eq!(
        mapped.models_dev(),
        ["cloudflare-ai-gateway", "cloudflare-workers-ai"]
    );
    assert_eq!(mapped.model_names(&ModelNames::default()), ["extra/model"]);

    let built_in = ProviderTable::built_in();
    assert_eq!(
        built_in.get(&profile("openai")).unwrap().models_dev(),
        ["openai"]
    );
    assert_eq!(
        built_in.get(&profile("openrouter")).unwrap().models_dev(),
        ["openrouter"]
    );
}

#[test]
fn a_configured_provider_entry_rejects_each_bad_key_by_name() {
    let valid = "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n";
    assert!(toml::from_str::<Config>(valid).is_ok());

    for name in [
        "openai",
        "openrouter",
        "openai_oauth",
        "openai_api_key",
        "acme/gateway",
    ] {
        let err = toml::from_str::<Config>(&format!(
            "[providers.\"{name}\"]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(err.contains("providers."), "{name}: {err}");
    }
    let err = toml::from_str::<Config>("[providers.\"\"]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n")
        .unwrap_err()
        .to_string();
    assert!(err.contains("providers"), "{err}");

    for bad in [
        "http://gateway.example.com/v1",
        "/v1",
        "not a url",
        "",
        "https://gateway.example.com/v1?key=1",
        "https://gateway.example.com/v1#frag",
        "https://user:pass@gateway.example.com/v1",
        "https://user@gateway.example.com/v1",
    ] {
        let err = toml::from_str::<Config>(&format!(
            "[providers.cf]\nurl = \"{bad}\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(err.contains("providers.cf.url"), "{bad:?}: {err}");
    }

    let err = toml::from_str::<Config>(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"messages\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("providers.cf.endpoint"), "{err}");
    assert!(
        err.contains("expected \"responses\" or \"chat_completions\""),
        "{err}"
    );

    for bad in ["", "   ", "x api key", "x:api-key", "x\\tapi-key"] {
        let err = toml::from_str::<Config>(&format!(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\ncredential_header = \"{bad}\"\n"
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("providers.cf.credential_header"),
            "{bad:?}: {err}"
        );
    }
}

#[test]
fn built_in_url_overrides_load_into_the_built_in_definitions() {
    let config: Config = toml::from_str(
        "[openrouter]\nurl = \"https://proxy.example/api/v1/\"\n\n[openai]\nurl = \"https://proxy.example/v1\"\n",
    )
    .unwrap();
    let openrouter = config.providers.get(&profile("openrouter")).unwrap();
    assert_eq!(openrouter.base_url(), "https://proxy.example/api/v1");
    assert_eq!(openrouter.endpoint(), &crate::config::Endpoint::Responses);
    let openai = config.providers.get(&profile("openai")).unwrap();
    assert_eq!(openai.base_url(), "https://proxy.example/v1");
    assert_eq!(openai.endpoint(), &crate::config::Endpoint::Responses);
}

#[test]
fn built_in_url_override_rejections_name_the_override_key() {
    for key in ["openrouter", "openai"] {
        for bad in [
            "http://proxy.example/v1",
            "/v1",
            "not a url",
            "",
            "https://proxy.example/v1?key=1",
            "https://proxy.example/v1#frag",
            "https://user:pass@proxy.example/v1",
            "https://user@proxy.example/v1",
        ] {
            let err = toml::from_str::<Config>(&format!("[{key}]\nurl = \"{bad}\"\n"))
                .unwrap_err()
                .to_string();
            assert!(err.contains(&format!("{key}.url")), "{key} {bad:?}: {err}");
        }
    }
}

#[test]
fn a_configured_provider_rejects_accept_and_content_type_as_its_credential_header() {
    for header in ["accept", "content-type"] {
        let raw: toml::Table = toml::from_str(&format!(
            "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\ncredential_header = \"{header}\"\n"
        ))
        .unwrap();

        let err = ProviderTable::parse(Some(&raw)).unwrap_err();

        assert_eq!(
            err,
            "providers.cf.credential_header: Miso sets this header itself and it cannot carry the credential",
            "{header}"
        );
    }
}

#[test]
fn a_configured_profile_is_the_model_provider_when_its_table_exists() {
    let config: Config = toml::from_str(
        "model = \"cf/llama-1\"\n\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();
    assert_eq!(config.model.provider(), profile("cf"));
    assert_eq!(config.model.model(), "llama-1");
}

#[test]
fn decision_model_parses_provider_and_arbitrary_model_segments() {
    for raw in ["openai/gpt-6-luna", "openrouter/anthropic/claude-opus-5.5"] {
        let toml_str = format!(r#"decision_model = "{raw}""#);
        toml::from_str::<Config>(&toml_str).unwrap();
        let table: toml::Table = toml::from_str(&toml_str).unwrap();
        assert_eq!(
            SavedDefaults::from_file(&table, &ProviderTable::built_in(), &ModelNames::default())
                .decision_model,
            Some(raw.parse().unwrap())
        );
    }
}

#[test]
fn decision_model_rejects_empty_invalid_and_unqualified_values() {
    for raw in [
        "",
        "   ",
        "gpt-6-luna",
        "openai/",
        "openai/   ",
        "bogus/model",
    ] {
        let toml_str = format!(r#"decision_model = "{raw}""#);
        assert!(toml::from_str::<Config>(&toml_str).is_err(), "{raw}");
    }
    // `provider` is never paired with `decision_model`.
    assert!(
        toml::from_str::<Config>("provider = \"openrouter\"\ndecision_model = \"gpt-6-luna\"")
            .is_err()
    );
}

#[test]
fn auto_approval_without_decision_model_loads_and_is_kept_in_saved_defaults() {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");
    std::fs::write(&path, "auto_approval = true\n").unwrap();

    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();

    assert!(loaded.saved.auto_approval);
    assert_eq!(loaded.saved.decision_model, None);
}

#[test]
fn auto_approval_must_be_a_boolean() {
    assert!(toml::from_str::<Config>(r#"auto_approval = "yes""#).is_err());
}

#[test]
fn fullscreen_is_read_from_the_file() {
    let fullscreen = !settings::default_fullscreen();
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");
    std::fs::write(&path, format!("fullscreen = {fullscreen}\n")).unwrap();

    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();

    assert_eq!(loaded.config.fullscreen, fullscreen);
    assert_eq!(loaded.saved.fullscreen, fullscreen);
}

#[test]
fn verbosity_is_read_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    for (name, level) in [
        ("quiet", Verbosity::Quiet),
        ("normal", Verbosity::Normal),
        ("verbose", Verbosity::Verbose),
    ] {
        std::fs::write(&path, format!("verbosity = \"{name}\"\n")).unwrap();
        let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
        assert_eq!(loaded.config.verbosity, level);
        assert_eq!(loaded.saved.verbosity, level);
    }
}

#[test]
fn verbosity_rejects_unknown_names_and_wrong_types() {
    for raw in ["\"loud\"", "true", "3", "{ quiet = {} }"] {
        let err = toml::from_str::<Config>(&format!("verbosity = {raw}")).unwrap_err();
        assert!(err.to_string().contains("verbosity"), "{err}");
        for name in ["quiet", "normal", "verbose"] {
            assert!(err.to_string().contains(name), "{err}");
        }
    }
}

#[test]
fn fullscreen_must_be_a_boolean() {
    assert!(toml::from_str::<Config>(r#"fullscreen = "yes""#).is_err());
}

fn spinner_verbs_of(toml_str: &str) -> SpinnerVerbs {
    toml::from_str::<Config>(toml_str).unwrap().spinner_verbs
}

#[test]
fn spinner_verbs_true_or_missing_is_default() {
    assert_eq!(
        spinner_verbs_of("spinner_verbs = true"),
        SpinnerVerbs::Default
    );
    assert_eq!(spinner_verbs_of(""), SpinnerVerbs::Default);
    assert_eq!(Config::default().spinner_verbs, SpinnerVerbs::Default);
}

#[test]
fn spinner_verbs_false_or_empty_list_is_off() {
    assert_eq!(spinner_verbs_of("spinner_verbs = false"), SpinnerVerbs::Off);
    assert_eq!(spinner_verbs_of("spinner_verbs = []"), SpinnerVerbs::Off);
}

#[test]
fn spinner_verbs_list_is_custom() {
    let SpinnerVerbs::Custom(custom) =
        spinner_verbs_of(r#"spinner_verbs = ["Cooking", "Hyperspacing"]"#)
    else {
        panic!("expected Custom");
    };

    assert_eq!(custom.words(), ["Cooking", "Hyperspacing"]);
}

#[test]
fn spinner_verbs_blank_and_ellipsis_words_are_cleaned_at_load() {
    let SpinnerVerbs::Custom(custom) =
        spinner_verbs_of(r#"spinner_verbs = ["Cooking…", " ", "Noodling..."]"#)
    else {
        panic!("expected Custom");
    };
    assert_eq!(custom.words(), ["Cooking", "Noodling"]);

    assert_eq!(
        spinner_verbs_of(r#"spinner_verbs = ["", "  "]"#),
        SpinnerVerbs::Off
    );
}

#[test]
fn spinner_verbs_number_fails_naming_the_key() {
    let err = toml::from_str::<Config>("spinner_verbs = 3").unwrap_err();

    assert!(err.to_string().contains("spinner_verbs"), "{err}");
}

fn load_keybinds(toml: &str, env: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");
    std::fs::write(&path, toml).unwrap();
    Config::load_from_env(
        &path,
        |key| {
            env.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        },
        &ModelNames::default(),
    )
}

#[test]
fn no_keybinds_table_is_the_default_keymap() {
    let config = load_keybinds("", &[]).unwrap();

    assert_eq!(config.keymap, crate::keymap::Keymap::default());
}

#[test]
fn keybinds_table_is_loaded_into_the_keymap() {
    let config = load_keybinds("[keybinds]\nleader = \"ctrl+g\"\n", &[]).unwrap();

    assert_eq!(
        config.keymap.resolve(&[], "ctrl+g".parse().unwrap()),
        crate::keymap::Resolution::Prefix
    );
}

#[test]
fn keybinds_survive_env_overrides() {
    let config = load_keybinds(
        "[keybinds]\nleader = \"ctrl+g\"\n",
        &[("MISO_MODEL", "openrouter/auto")],
    )
    .unwrap();

    assert_eq!(
        config.keymap.resolve(&[], "ctrl+g".parse().unwrap()),
        crate::keymap::Resolution::Prefix
    );
}

#[test]
fn an_invalid_keybind_names_the_entry() {
    let err = load_keybinds("[keybinds]\n\"command.nope\" = \"ctrl+o\"\n", &[]).unwrap_err();

    assert!(
        matches!(&err, ConfigError::Validation(message) if message.contains("command.nope")),
        "{err}"
    );
}

#[test]
fn keybinds_must_be_a_table() {
    let err = load_keybinds("keybinds = \"ctrl+o\"\n", &[]).unwrap_err();

    assert!(
        matches!(&err, ConfigError::Validation(message) if message.contains("keybinds")),
        "{err}"
    );
}

#[test]
fn a_credential_that_is_not_an_environment_variable_name_is_rejected_without_echoing_it() {
    for value in ["sk-abc.def", "", "  ", "1TOKEN"] {
        let raw: toml::Table = toml::from_str(&format!(
            "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"{value}\"\n"
        ))
        .unwrap();
        let err = ProviderTable::parse(Some(&raw)).unwrap_err();
        assert!(
            err.contains("credential: must name an environment variable"),
            "{err}"
        );
        assert!(value.trim().is_empty() || !err.contains(value), "{err}");
    }
}

#[test]
fn flush_on_exit_is_read_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "flush_on_exit = true\n").unwrap();

    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();

    assert!(loaded.saved.flush_on_exit);
}

#[test]
fn flush_on_exit_must_be_a_boolean() {
    assert!(toml::from_str::<Config>(r#"flush_on_exit = "yes""#).is_err());
}

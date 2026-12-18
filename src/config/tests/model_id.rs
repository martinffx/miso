use super::*;

#[test]
fn legacy_openai_provider_names_load_as_openai() {
    for raw in ["openai", "openai_oauth", "openai_api_key"] {
        assert_eq!(
            ProviderId::from_spelling(raw).unwrap(),
            profile("openai"),
            "{raw}"
        );
    }
    assert_eq!(profile("openai").to_string(), "openai");
    assert_eq!(profile("openrouter").to_string(), "openrouter");
}

#[test]
fn model_id_parses_provider_prefix_and_keeps_the_rest_as_model() {
    let id: ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();

    assert_eq!(id.provider(), profile("openrouter"));
    assert_eq!(id.model(), "moonshotai/kimi-k3");
}

#[test]
fn model_id_accepts_any_provider_name_and_rejects_a_bare_model() {
    let id: ModelId = "bedrock/opus-5.5".parse().unwrap();
    assert_eq!(id.provider().as_str(), "bedrock");
    assert_eq!(id.model(), "opus-5.5");
    assert!("openai/".parse::<ModelId>().is_err());
    assert!("/model".parse::<ModelId>().is_err());
    assert!("gpt-6.1-sol".parse::<ModelId>().is_err());
}

#[test]
fn model_id_display_round_trips_through_parse() {
    for raw in ["openai/gpt-6.1-sol", "openrouter/moonshotai/kimi-k3"] {
        let id: ModelId = raw.parse().unwrap();
        assert_eq!(id.to_string(), raw);
        assert_eq!(id.to_string().parse::<ModelId>().unwrap(), id);
    }
}

#[test]
fn model_id_serializes_as_a_string() {
    #[derive(Deserialize, serde::Serialize)]
    struct Holder {
        model: ModelId,
    }
    let holder: Holder = toml::from_str("model = \"openrouter/z-ai/glm-5.3\"").unwrap();
    assert_eq!(holder.model.provider(), profile("openrouter"));
    assert_eq!(
        toml::to_string(&holder).unwrap().trim(),
        "model = \"openrouter/z-ai/glm-5.3\""
    );
}

#[test]
fn model_id_from_legacy_pair_accepts_already_prefixed_models() {
    let openai = ModelId::from_legacy(profile("openai"), "openai/gpt-6.1-sol");
    assert_eq!(openai.to_string(), "openai/gpt-6.1-sol");

    let routed = ModelId::from_legacy(profile("openrouter"), "openai/gpt-5.5");
    assert_eq!(routed.to_string(), "openrouter/openai/gpt-5.5");
    assert_eq!(routed.model(), "openai/gpt-5.5");
}

#[test]
fn model_id_from_legacy_strips_the_claude_agent_prefix() {
    let opus = ModelId::from_legacy(profile("claude-agent"), "claude-agent/opus");
    assert_eq!(opus.to_string(), "claude-agent/opus");
    assert_eq!(opus.model(), "opus");
}

#[test]
fn claude_agent_prefix_is_not_doubled_by_env_or_legacy_keys() {
    let config = load_with_env(
        "model = \"claude-agent/opus\"",
        &[("MISO_PROVIDER", "claude-agent")],
    )
    .unwrap();
    assert_eq!(config.model.to_string(), "claude-agent/opus");

    let config = load_with_env(
        "",
        &[
            ("MISO_PROVIDER", "claude-agent"),
            ("MISO_MODEL", "claude-agent/sonnet"),
        ],
    )
    .unwrap();
    assert_eq!(config.model.to_string(), "claude-agent/sonnet");

    let config = load_with_env(
        "provider = \"claude-agent\"\nmodel = \"claude-agent/haiku\"",
        &[],
    )
    .unwrap();
    assert_eq!(config.model.to_string(), "claude-agent/haiku");
}

#[test]
fn model_id_from_legacy_keeps_openrouter_models_named_openrouter() {
    let auto = ModelId::from_legacy(profile("openrouter"), "openrouter/auto");
    assert_eq!(auto.model(), "openrouter/auto");
    assert_eq!(auto.to_string(), "openrouter/openrouter/auto");
}

#[test]
fn removed_api_key_config_returns_migration_guidance() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    writeln!(tmpfile, "api_key = \"sk-test\"").unwrap();

    let err = Config::load_from(tmpfile.path(), &ModelNames::default()).unwrap_err();

    assert_eq!(
        err.to_string(),
        "config key 'api_key' has been removed; store provider credentials with `miso auth openai`, `miso auth openrouter`, or environment variables instead"
    );
}

#[test]
fn removed_endpoint_config_returns_migration_guidance() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    writeln!(tmpfile, "endpoint = \"https://example.com/v1\"").unwrap();

    let err = Config::load_from(tmpfile.path(), &ModelNames::default()).unwrap_err();

    assert_eq!(
        err.to_string(),
        "config key 'endpoint' has been removed; set the base URL with `[openai] url` or a `[providers.<name>]` entry instead"
    );
}

#[test]
fn removed_cloudflare_config_returns_migration_guidance() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        tmpfile,
        "[cloudflare]\nurl = \"https://gateway.example.com/v1\""
    )
    .unwrap();

    let err = Config::load_from(tmpfile.path(), &ModelNames::default()).unwrap_err();

    assert_eq!(
        err.to_string(),
        "config key 'cloudflare' has been removed; configure Cloudflare as a Provider Profile with a `[providers.<name>]` entry instead"
    );
}

#[test]
fn empty_model_values_return_startup_errors() {
    // A blank model is no longer representable as a `ModelId`, so the rule is
    // enforced where the setting is parsed.
    let err = toml::from_str::<Config>("model = \"   \"").unwrap_err();
    assert!(err.to_string().contains("model must not be empty"), "{err}");

    let err = load_with_env("", &[("MISO_MODEL", "   ")]).unwrap_err();
    assert_eq!(err.to_string(), "model must not be empty");
}

#[test]
fn a_blank_model_after_the_provider_is_rejected() {
    assert!(matches!(
        "openai/   ".parse::<ModelId>(),
        Err(ModelIdError::EmptyModel(_))
    ));
}

#[test]
fn combined_model_and_provider_plus_bare_model_resolve_to_the_same_model_id() {
    let combined: Config = toml::from_str("model = \"openrouter/moonshotai/kimi-k3\"").unwrap();
    let legacy: Config =
        toml::from_str("provider = \"openrouter\"\nmodel = \"moonshotai/kimi-k3\"").unwrap();
    assert_eq!(combined.model, legacy.model);
    assert_eq!(combined.model.provider(), profile("openrouter"));
    assert_eq!(combined.model.model(), "moonshotai/kimi-k3");
}

#[test]
fn bare_model_without_provider_pairs_with_the_default_provider() {
    for raw in ["gpt-5.5", "gpt-6.1-sol"] {
        let config: Config = toml::from_str(&format!("model = \"{raw}\"")).unwrap();
        assert_eq!(config.model, ModelId::from_legacy(profile("openai"), raw));
    }
}

#[test]
fn provider_without_model_keeps_the_default_model_for_that_provider() {
    let config: Config = toml::from_str("provider = \"openrouter\"").unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "deepseek/deepseek-v4.1-flash-1017")
    );

    let config: Config = toml::from_str("provider = \"openai\"").unwrap();
    assert_eq!(config.model.to_string(), "openai/gpt-6.2-sol");
}

#[test]
fn env_overrides_resolve_provider_and_model_as_before() {
    // A bare MISO_MODEL keeps the configured provider.
    let config = load_with_env("", &[("MISO_MODEL", "gpt-5.5")]).unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openai"), "gpt-5.5")
    );

    // A combined MISO_MODEL names its own provider.
    let config = load_with_env("", &[("MISO_MODEL", "openrouter/z-ai/glm-5.3")]).unwrap();
    assert_eq!(config.model.provider(), profile("openrouter"));
    assert_eq!(config.model.model(), "z-ai/glm-5.3");

    // Both env vars together pair as the legacy two-key form.
    let config = load_with_env(
        "",
        &[
            ("MISO_PROVIDER", OPENROUTER_PROVIDER),
            ("MISO_MODEL", "moonshotai/kimi-k2.6"),
        ],
    )
    .unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "moonshotai/kimi-k2.6")
    );
}

#[test]
fn env_model_does_not_flip_a_file_configured_provider() {
    let file = "provider = \"openrouter\"\nmodel = \"moonshotai/kimi-k2.6\"";

    let config = load_with_env(file, &[("MISO_MODEL", "openai/gpt-5.5")]).unwrap();
    assert_eq!(config.model.provider(), profile("openrouter"));
    assert_eq!(config.model.model(), "openai/gpt-5.5");

    let config = load_with_env(file, &[("MISO_MODEL", "x")]).unwrap();
    assert_eq!(config.model.provider(), profile("openrouter"));
    assert_eq!(config.model.model(), "x");
}

const CF_ENTRY: &str = "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n";

fn load_state_with_env(contents: &str, env: &[(&str, &str)]) -> Result<LoadedConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_with_state_from_env(
        &path,
        |key| {
            env.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        },
        &ModelNames::default(),
    )
}

#[test]
fn env_provider_accepts_a_configured_profile_and_locks_the_model() {
    let loaded = load_state_with_env(CF_ENTRY, &[("MISO_PROVIDER", "cf")]).unwrap();
    assert!(loaded.config.providers.get(&profile("cf")).is_some());
    let lock = loaded
        .env_locks
        .get(&SettingKey::Model)
        .expect("the model is locked");
    assert_eq!(lock.var, "MISO_PROVIDER");
    assert_eq!(lock.value, loaded.config.model.to_string());
    let state = ConfigState::new(
        loaded.saved.clone(),
        loaded.env_locks.clone(),
        Path::new("/tmp/miso.toml"),
    );
    assert_eq!(state.effective_model(), loaded.config.model);
}

#[test]
fn env_provider_rejects_a_name_without_a_configured_table() {
    let err = load_with_env("", &[("MISO_PROVIDER", "cf")]).unwrap_err();
    assert!(
        matches!(&err, ConfigError::Validation(message)
            if message == "unsupported provider 'cf'; supported providers: claude-agent, openai, openrouter"),
        "{err}"
    );
}

#[test]
fn env_model_resolves_a_configured_profiles_model_when_its_table_exists() {
    let config = load_with_env(CF_ENTRY, &[("MISO_MODEL", "cf/llama-1")]).unwrap();
    assert_eq!(config.model.provider(), profile("cf"));
    assert_eq!(config.model.model(), "llama-1");
    assert_eq!(config.model.to_string(), "cf/llama-1");
}

#[test]
fn env_model_rejects_a_provider_without_a_configured_table() {
    let from_env = load_with_env("", &[("MISO_MODEL", "cf/llama-1")]).unwrap_err();
    let from_file = load_with_env("model = \"cf/llama-1\"\n", &[]).unwrap_err();
    for err in [from_env, from_file] {
        assert!(
            err.to_string().contains("unsupported provider 'cf'"),
            "{err}"
        );
    }
}

#[test]
fn a_bare_model_with_a_slash_is_accepted_when_the_provider_key_names_it() {
    let config = load_with_env(
        "provider = \"openrouter\"\nmodel = \"anthropic/claude-3.5-sonnet\"\n",
        &[],
    )
    .unwrap();
    assert_eq!(
        config.model.to_string(),
        "openrouter/anthropic/claude-3.5-sonnet"
    );

    let config = load_with_env(
        &format!("provider = \"cf\"\nmodel = \"llama-1\"\n\n{CF_ENTRY}"),
        &[],
    )
    .unwrap();
    assert_eq!(config.model.to_string(), "cf/llama-1");
}

#[test]
fn openai_with_a_configured_profile_name_after_it_keeps_it_in_the_model() {
    let config = load_with_env("model = \"openai/cf/llama-1\"\n", &[]).unwrap();
    assert_eq!(config.model.provider(), profile("openai"));
    assert_eq!(config.model.model(), "cf/llama-1");
    assert_eq!(config.model.to_string(), "openai/cf/llama-1");
}

#[test]
fn a_model_without_a_slash_falls_back_to_the_default_provider() {
    let from_file = load_with_env("model = \"gpt-5.5\"\n", &[]).unwrap();
    let from_env = load_with_env("", &[("MISO_MODEL", "gpt-5.5")]).unwrap();
    for config in [from_file, from_env] {
        assert_eq!(
            config.model,
            ModelId::from_legacy(profile("openai"), "gpt-5.5")
        );
        assert_eq!(config.model.to_string(), "openai/gpt-5.5");
    }
}

#[test]
fn env_provider_alone_keeps_the_default_model_string() {
    let config = load_with_env("", &[("MISO_PROVIDER", OPENROUTER_PROVIDER)]).unwrap();
    assert_eq!(config.model.provider(), profile("openrouter"));
    assert_eq!(config.model.model(), "deepseek/deepseek-v4.1-flash-1017");
}

#[test]
fn legacy_openai_spellings_in_config_load_as_openai() {
    for raw in ["openai", "openai_oauth", "openai_api_key"] {
        let config: Config =
            toml::from_str(&format!("provider = \"{raw}\"\nmodel = \"openai/gpt-5.5\"")).unwrap();
        assert_eq!(config.model.provider(), profile("openai"), "{raw}");
        assert_eq!(config.model.to_string(), "openai/gpt-5.5", "{raw}");
    }
    let config: Config = toml::from_str("model = \"openai_oauth/gpt-5.5\"").unwrap();
    assert_eq!(config.model.provider(), profile("openai"));
}

fn load_state_with_names(
    contents: &str,
    env: &[(&str, &str)],
    model_names: &ModelNames,
) -> Result<LoadedConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_with_state_from_env(
        &path,
        |key| {
            env.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        },
        model_names,
    )
}

const CF_MAPPED_ENTRY: &str = "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\nmodels = [\"extra/b\", \"extra/a\"]\n";

fn mapped_names() -> ModelNames {
    ModelNames::new(std::collections::BTreeMap::from([(
        "dev".to_string(),
        vec!["zeta".to_string(), "alpha".to_string()],
    )]))
}

#[test]
fn a_configured_profile_named_without_a_model_uses_its_first_model_alphabetically_from_file_and_env()
 {
    let names = mapped_names();
    let expected: ModelId = "cf/alpha".parse().unwrap();

    let loaded = load_state_with_names(
        &format!("provider = \"cf\"\n\n{CF_MAPPED_ENTRY}"),
        &[],
        &names,
    )
    .unwrap();
    assert_eq!(loaded.config.model, expected);
    assert_eq!(loaded.saved.model, expected);

    let loaded =
        load_state_with_names(CF_MAPPED_ENTRY, &[("MISO_PROVIDER", "cf")], &names).unwrap();
    assert_eq!(loaded.config.model, expected);
    let lock = loaded
        .env_locks
        .get(&SettingKey::Model)
        .expect("the model is locked");
    assert_eq!(lock.var, "MISO_PROVIDER");
    assert_eq!(lock.value, "cf/alpha");
    let state = ConfigState::new(
        loaded.saved.clone(),
        loaded.env_locks.clone(),
        Path::new("/tmp/miso.toml"),
    );
    assert_eq!(state.effective_model(), expected);
}

#[test]
fn a_configured_profile_named_without_a_model_and_no_models_keeps_the_configured_default() {
    let names = ModelNames::default();
    let default = Config::default().model;

    let loaded =
        load_state_with_names(&format!("provider = \"cf\"\n\n{CF_ENTRY}"), &[], &names).unwrap();
    assert_eq!(loaded.config.model, default);
    assert_eq!(loaded.saved.model, default);

    let loaded = load_state_with_names(CF_ENTRY, &[("MISO_PROVIDER", "cf")], &names).unwrap();
    assert_eq!(loaded.config.model, default);
    let lock = loaded
        .env_locks
        .get(&SettingKey::Model)
        .expect("the model is locked");
    assert_eq!(lock.var, "MISO_PROVIDER");
    assert_eq!(lock.value, default.to_string());
    let state = ConfigState::new(
        loaded.saved.clone(),
        loaded.env_locks.clone(),
        Path::new("/tmp/miso.toml"),
    );
    assert_eq!(state.effective_model(), default);
}

#[test]
fn removed_projection_tool_input_chars_key_still_loads() {
    let config: Config =
        toml::from_str("[tools.limits]\nprojection_tool_input_chars = 8000").unwrap();
    config.validate().unwrap();
    assert_eq!(config.tools.limits, ToolLimits::default());
}

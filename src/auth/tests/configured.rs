use super::*;

fn config_with_cf() -> crate::config::Config {
    toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap()
}

fn cf() -> (ProviderId, ProviderDefinition) {
    let provider = profile("cf");
    let definition = config_with_cf().providers.get(&provider).unwrap().clone();
    (provider, definition)
}

#[test]
fn a_configured_profile_reads_its_token_from_the_named_variable() {
    let (provider, definition) = cf();

    let resolved =
        resolve_credentials_for_definition(&provider, &definition, &AuthStore::default(), |name| {
            (name == "CF_TOKEN").then(|| "  from-env  ".to_string())
        })
        .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::ConfiguredToken {
            token: secret("from-env")
        }
    );
}

#[test]
fn an_unset_variable_makes_the_profile_unavailable_with_a_hint_naming_it() {
    let (provider, definition) = cf();

    let err =
        resolve_credentials_for_definition(&provider, &definition, &AuthStore::default(), |_| None)
            .unwrap_err();
    assert_eq!(err.to_string(), "cf credentials not found; set CF_TOKEN");
    assert_eq!(
        credential_status(
            &ProviderKind::Http(provider.clone()),
            &config_with_cf().providers,
            &AuthStore::default(),
            |_| None
        ),
        CredentialStatus::Missing {
            hint: "cf credentials not found; set CF_TOKEN".to_string()
        }
    );
}

#[test]
fn a_blank_variable_counts_as_unset() {
    let (provider, definition) = cf();

    assert!(
        resolve_credentials_for_definition(&provider, &definition, &AuthStore::default(), |name| {
            (name == "CF_TOKEN").then(|| "   ".to_string())
        })
        .is_err()
    );
}

#[test]
fn the_configured_token_is_absent_from_debug_output() {
    let (provider, definition) = cf();
    let resolved =
        resolve_credentials_for_definition(&provider, &definition, &AuthStore::default(), |_| {
            Some("secret-token".to_string())
        })
        .unwrap();

    let debug = format!("{resolved:?}");
    assert!(!debug.contains("secret-token"), "{debug}");
}

#[test]
fn credentials_resolve_through_the_configured_models_provider_table() {
    let config = config_with_cf();
    let mut config = config;
    config.model = "cf/llama-1".parse().unwrap();

    let resolved = resolve_credentials_for_provider(&config, &AuthStore::default(), |name| {
        (name == "CF_TOKEN").then(|| "cf-secret".to_string())
    })
    .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::ConfiguredToken {
            token: secret("cf-secret")
        }
    );
}

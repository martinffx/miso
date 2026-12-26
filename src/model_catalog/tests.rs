use super::*;
use crate::config::Config;
use std::io;

const FIXTURE: &[u8] = include_bytes!("fixtures/api.json");

const SHARED_DOCUMENT: &[u8] = br#"{
  "first": {"models": {
    "shared": {"cost": {"input": 1.0, "output": 2.0}, "limit": {"context": 1000}}
  }},
  "second": {"models": {
    "shared": {"cost": {"input": 10.0, "output": 20.0}, "limit": {"context": 2000}},
    "only-second": {"cost": {"input": 5.0, "output": 6.0}, "limit": {"context": 3000}}
  }}
}"#;

fn configured(name: &str, extra: &str) -> String {
    format!(
        "[providers.{name}]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n{extra}"
    )
}

fn catalog_with(config_toml: &str, document: &[u8]) -> ModelCatalog {
    let config: Config = toml::from_str(config_toml).unwrap();
    let catalog = ModelCatalog::with_providers(config.providers);
    catalog.publish(Catalog::parse(document).unwrap());
    catalog
}

#[derive(Clone)]
struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn logged<T>(run: impl FnOnce() -> T) -> (T, String) {
    let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    // Keep a second live dispatcher so a parallel test does not turn these logs off.
    let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let value = run();
    let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    (value, output)
}

fn warn_lines(logs: &str) -> Vec<&str> {
    logs.lines().filter(|line| line.contains("WARN")).collect()
}

fn id(raw: &str) -> ModelId {
    raw.parse().unwrap()
}

fn fixture() -> Catalog {
    Catalog::parse(FIXTURE).unwrap()
}

fn lookup(model: &str) -> Option<ModelInfo> {
    ModelCatalog::loaded(fixture()).lookup(&id(model))
}

fn tokens(input: u64, cached: u64, output: u64) -> TokenCounts {
    TokenCounts {
        input,
        cached,
        output,
    }
}

#[test]
fn built_in_profiles_look_up_only_their_own_models_dev_provider() {
    assert!(lookup("openai/gpt-full").is_some());
    assert!(lookup("openrouter/moonshotai/kimi-test").is_some());
    assert!(lookup("openai/claude-test").is_none());
    assert!(lookup("openrouter/claude-test").is_none());
}

#[test]
fn a_configured_profiles_model_is_priced_from_its_mapping() {
    let catalog = catalog_with(&configured("cf", "models_dev = [\"anthropic\"]\n"), FIXTURE);
    assert_eq!(
        catalog.lookup(&id("cf/claude-test")),
        Some(ModelInfo {
            price: Some(Price {
                input: 3_000_000,
                output: 15_000_000,
                cache_read: None,
            }),
            context: Some(200_000),
            input_limit: None,
        })
    );
}

#[test]
fn a_configured_profile_without_models_dev_maps_to_its_own_name() {
    let catalog = catalog_with(&configured("anthropic", ""), FIXTURE);
    assert_eq!(
        catalog
            .lookup(&id("anthropic/claude-test"))
            .unwrap()
            .context,
        Some(200_000)
    );
}

#[test]
fn the_first_mapping_that_has_the_model_wins() {
    let catalog = catalog_with(
        &format!(
            "{}[providers.casey]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CASEY_TOKEN\"\nmodels_dev = [\"second\", \"first\"]\n",
            configured("cf", "models_dev = [\"first\", \"second\"]\n")
        ),
        SHARED_DOCUMENT,
    );
    let first = catalog.lookup(&id("cf/shared")).unwrap();
    assert_eq!(first.price.unwrap().input, 1_000_000);
    assert_eq!(first.context, Some(1000));

    let second = catalog.lookup(&id("casey/shared")).unwrap();
    assert_eq!(second.price.unwrap().input, 10_000_000);
    assert_eq!(second.context, Some(2000));

    // A model the first mapping lacks comes from the next mapping that has it.
    assert_eq!(
        catalog.lookup(&id("cf/only-second")).unwrap().context,
        Some(3000)
    );
}

#[test]
fn a_model_in_no_mapping_has_no_price_and_no_limits() {
    let catalog = catalog_with(
        &configured("cf", "models_dev = [\"first\"]\n"),
        SHARED_DOCUMENT,
    );
    assert_eq!(catalog.lookup(&id("cf/only-second")), None);
    assert_eq!(catalog.lookup(&id("cf/absent")), None);
}

#[test]
fn publish_warns_once_for_each_missing_models_dev_provider() {
    let config = configured(
        "cf",
        "models_dev = [\"anthropic\", \"missing-a\", \"missing-b\"]\n",
    );
    let ((), logs) = logged(|| {
        let config: Config = toml::from_str(&config).unwrap();
        let catalog = ModelCatalog::with_providers(config.providers);
        catalog.publish(Catalog::parse(FIXTURE).unwrap());
    });
    let warnings = warn_lines(&logs);
    assert_eq!(warnings.len(), 2, "{logs}");
    assert!(
        warnings.iter().any(|line| line.contains("missing-a")),
        "{logs}"
    );
    assert!(
        warnings.iter().any(|line| line.contains("missing-b")),
        "{logs}"
    );
}

#[test]
fn lookup_warns_once_for_a_model_missing_from_the_mapping() {
    let config = configured("cf", "models_dev = [\"openai\"]\n");
    let (lookups, logs) = logged(|| {
        let config: Config = toml::from_str(&config).unwrap();
        let catalog = ModelCatalog::with_providers(config.providers);
        catalog.publish(Catalog::parse(FIXTURE).unwrap());
        (
            catalog.lookup(&id("cf/claude-test")),
            catalog.lookup(&id("cf/claude-test")),
        )
    });
    assert_eq!(lookups, (None, None));
    let warnings = warn_lines(&logs);
    assert_eq!(warnings.len(), 1, "{logs}");
    assert!(warnings[0].contains("cf/claude-test"), "{logs}");
}

#[test]
fn lookup_while_no_catalog_is_published_does_not_warn() {
    let config = configured("cf", "models_dev = [\"openai\"]\n");
    let (lookup, logs) = logged(|| {
        let config: Config = toml::from_str(&config).unwrap();
        let catalog = ModelCatalog::with_providers(config.providers);
        catalog.lookup(&id("cf/claude-test"))
    });
    assert_eq!(lookup, None);
    assert!(warn_lines(&logs).is_empty(), "{logs}");
}

#[test]
fn a_model_still_missing_after_a_refresh_warns_only_once() {
    let config = configured("cf", "models_dev = [\"openai\"]\n");
    let (lookups, logs) = logged(|| {
        let config: Config = toml::from_str(&config).unwrap();
        let catalog = ModelCatalog::with_providers(config.providers);
        catalog.publish(Catalog::parse(FIXTURE).unwrap());
        let first = catalog.lookup(&id("cf/claude-test"));
        catalog.publish(Catalog::parse(FIXTURE).unwrap());
        let second = catalog.lookup(&id("cf/claude-test"));
        (first, second)
    });
    assert_eq!(lookups, (None, None));
    let warnings = warn_lines(&logs);
    assert_eq!(warnings.len(), 1, "{logs}");
    assert!(warnings[0].contains("cf/claude-test"), "{logs}");
}

#[test]
fn parse_converts_usd_per_million_to_micro_usd() {
    assert_eq!(
        lookup("openai/gpt-full"),
        Some(ModelInfo {
            price: Some(Price {
                input: 1_250_000,
                output: 10_000_000,
                cache_read: Some(125_000),
            }),
            context: Some(400_000),
            input_limit: None,
        })
    );
}

#[test]
fn openrouter_vendor_model_ids_look_up_through_model_id() {
    let info = lookup("openrouter/moonshotai/kimi-test").unwrap();
    assert_eq!(info.context, Some(262_144));
    assert_eq!(info.price.unwrap().input, 600_000);
    // The same model name under the other provider is a different entry.
    assert!(lookup("openai/moonshotai/kimi-test").is_none());
    assert!(lookup("openrouter/openai/gpt-full").is_some());
}

#[test]
fn a_profile_without_models_dev_data_looks_up_as_none_even_when_openrouter_has_the_same_name() {
    assert!(lookup("openrouter/moonshotai/kimi-test").is_some());
    assert!(lookup("acme/moonshotai/kimi-test").is_none());
}

#[test]
fn missing_or_negative_input_or_output_price_gives_no_price() {
    for model in [
        "openai/gpt-negative",
        "openai/gpt-no-output-price",
        "openai/gpt-bad-types",
        "openai/gpt-no-cost",
    ] {
        assert_eq!(lookup(model).unwrap().price, None, "{model}");
    }
}

#[test]
fn missing_cache_read_gives_no_cache_read() {
    let price = lookup("openai/gpt-no-cache").unwrap().price.unwrap();
    assert_eq!(price.cache_read, None);
    assert_eq!(price.input, 2_000_000);
}

#[test]
fn missing_or_bad_limit_gives_no_context() {
    assert_eq!(lookup("openai/gpt-no-limit").unwrap().context, None);
    assert_eq!(lookup("openai/gpt-bad-types").unwrap().context, None);
}

#[test]
fn input_limit_is_parsed_and_missing_gives_none() {
    let capped = lookup("openai/gpt-capped").unwrap();
    assert_eq!(capped.input_limit, Some(272_000));
    assert_eq!(capped.context, Some(400_000));
    assert_eq!(lookup("openai/gpt-full").unwrap().input_limit, None);
    assert_eq!(lookup("openai/gpt-bad-types").unwrap().input_limit, None);
}

#[test]
fn a_zero_context_or_input_limit_gives_none() {
    let info = lookup("openai/gpt-zero-limit").unwrap();
    assert_eq!(info.context, None);
    assert_eq!(info.input_limit, None);
}

#[test]
fn bad_entries_do_not_hide_the_good_part() {
    let info = lookup("openai/gpt-negative").unwrap();
    assert_eq!(info.price, None);
    assert_eq!(info.context, Some(64_000));
}

#[test]
fn unparseable_document_is_an_error() {
    assert!(Catalog::parse(b"not json").is_err());
    assert!(Catalog::parse(b"[]").is_err());
    assert!(Catalog::parse(b"").is_err());
}

#[test]
fn document_without_supported_providers_is_an_empty_catalog() {
    let catalog = ModelCatalog::loaded(Catalog::parse(b"{}").unwrap());
    assert_eq!(catalog.lookup(&id("openai/gpt-full")), None);
}

#[test]
fn estimate_applies_the_formula_with_cache_read() {
    let price = Price {
        input: 1_250_000,
        output: 10_000_000,
        cache_read: Some(125_000),
    };
    // 400 * 1.25 + 800 * 0.125 + 300 * 10, per million.
    assert_eq!(price.estimate(tokens(1200, 800, 300)), MicroUsd(3600));
}

#[test]
fn estimate_rounds_a_fractional_total_to_the_nearest_micro_usd() {
    let price = |input| Price {
        input,
        output: 0,
        cache_read: None,
    };
    // One token at 1.4, 1.5 and 1.6 micro-USD.
    assert_eq!(price(1_400_000).estimate(tokens(1, 0, 0)), MicroUsd(1));
    assert_eq!(price(1_500_000).estimate(tokens(1, 0, 0)), MicroUsd(2));
    assert_eq!(price(1_600_000).estimate(tokens(1, 0, 0)), MicroUsd(2));
}

#[test]
fn estimate_prices_cached_tokens_at_input_price_without_cache_read() {
    let price = Price {
        input: 1_250_000,
        output: 10_000_000,
        cache_read: None,
    };
    assert_eq!(price.estimate(tokens(1200, 800, 300)), MicroUsd(4500));
}

#[test]
fn estimate_caps_cached_at_input() {
    let price = Price {
        input: 1_250_000,
        output: 10_000_000,
        cache_read: Some(125_000),
    };
    assert_eq!(
        price.estimate(tokens(1200, 5000, 300)),
        price.estimate(tokens(1200, 1200, 300))
    );
    assert_eq!(price.estimate(tokens(1200, 1200, 300)), MicroUsd(3150));
}

#[test]
fn estimate_of_no_tokens_is_zero() {
    let price = Price {
        input: 1,
        output: 1,
        cache_read: None,
    };
    assert_eq!(price.estimate(TokenCounts::default()), MicroUsd(0));
}

#[test]
fn empty_catalog_looks_up_nothing() {
    assert_eq!(ModelCatalog::empty().lookup(&id("openai/gpt-full")), None);
}

#[test]
fn loaded_catalog_looks_up_entries_through_every_clone() {
    let catalog = ModelCatalog::loaded(fixture());
    let clone = catalog.clone();
    assert!(catalog.lookup(&id("openai/gpt-full")).is_some());
    assert!(clone.lookup(&id("openai/gpt-full")).is_some());
}

#[test]
fn publish_is_seen_by_existing_clones() {
    let catalog = ModelCatalog::empty();
    let clone = catalog.clone();
    catalog.publish(fixture());
    assert!(clone.lookup(&id("openai/gpt-full")).is_some());
}

/// Entries of every wrong shape, beside one good model whose keys carry JSON escapes.
const ODD_SHAPES: &[u8] = br#"{
  "text": "nope",
  "list": [{"models": {"m": {}}}],
  "null-models": {"models": null},
  "list-models": {"models": ["m"]},
  "no-models": {"name": "x"},
  "open\u0061i": {"models": {
    "nul\u006c": null,
    "number": 7,
    "g\u006fod": {"limit": {"context": 1000}}
  }}
}"#;

#[test]
fn entries_of_the_wrong_shape_give_no_models_or_no_facts() {
    let catalog = Catalog::parse(ODD_SHAPES).unwrap();
    for provider in ["text", "list", "null-models", "list-models", "no-models"] {
        assert!(catalog.has_provider(provider), "{provider}");
        assert_eq!(catalog.get(provider, "m"), None, "{provider}");
    }
    let catalog = ModelCatalog::loaded(catalog);
    for model in ["openai/null", "openai/number"] {
        let info = catalog.lookup(&id(model)).unwrap();
        assert_eq!((info.price, info.context), (None, None), "{model}");
    }
    assert_eq!(
        catalog.lookup(&id("openai/good")).unwrap().context,
        Some(1000)
    );
}

use super::*;

const FIXTURE: &[u8] = include_bytes!("fixtures/api.json");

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
fn parse_keeps_openai_and_openrouter_only() {
    assert!(lookup("openai/gpt-full").is_some());
    assert!(lookup("openrouter/moonshotai/kimi-test").is_some());
    assert!(lookup("openai/claude-test").is_none());
    assert!(lookup("openrouter/claude-test").is_none());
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

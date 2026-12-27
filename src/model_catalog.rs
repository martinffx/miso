//! The Model Catalog: per-model prices and context windows from models.dev.
//! Pure core (`Catalog::parse`, `Price::estimate`) plus a cheap-to-clone handle
//! the Agent reads. It imports no Agent or UI types.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::config::{ModelId, ProviderKind, ProviderTable};
use crate::miso_core::provider::types::{MicroUsd, TokenCounts};

pub mod fetch;

const TOKENS_PER_PRICE_UNIT: u128 = 1_000_000;

/// A model's price in micro-USD per 1M tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    pub input: u64,
    pub output: u64,
    pub cache_read: Option<u64>,
}

impl Price {
    /// `(input - cached) * input + cached * (cache_read or input) + output * output`,
    /// with `cached` capped at `input`, rounded to the nearest micro-USD.
    pub fn estimate(&self, tokens: TokenCounts) -> MicroUsd {
        let cached = tokens.cached.min(tokens.input);
        let fresh = tokens.input - cached;
        let total = u128::from(fresh) * u128::from(self.input)
            + u128::from(cached) * u128::from(self.cache_read.unwrap_or(self.input))
            + u128::from(tokens.output) * u128::from(self.output);
        let micro = (total + TOKENS_PER_PRICE_UNIT / 2) / TOKENS_PER_PRICE_UNIT;
        MicroUsd(u64::try_from(micro).unwrap_or(u64::MAX))
    }
}

/// What the catalog knows about one model. Either part may be missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelInfo {
    pub price: Option<Price>,
    pub context: Option<u64>,
    /// The model's prompt limit, when it is smaller than the context window.
    pub input_limit: Option<u64>,
}

/// The models.dev document did not parse.
#[derive(Debug, thiserror::Error)]
#[error("models.dev document is not valid: {0}")]
pub struct CatalogError(#[from] serde_json::Error);

/// Models of every models.dev provider, parsed from models.dev `api.json`.
#[derive(Debug, Default)]
pub struct Catalog {
    providers: HashMap<String, HashMap<String, ModelInfo>>,
}

impl Catalog {
    /// Keeps every models.dev provider. A bad entry yields `None` fields; only an
    /// unparseable document is an error.
    pub fn parse(bytes: &[u8]) -> Result<Self, CatalogError> {
        let document: HashMap<String, &RawValue> = serde_json::from_slice(bytes)?;
        Ok(Self {
            providers: document
                .into_iter()
                .map(|(provider, entry)| (provider, parse_models(entry)))
                .collect(),
        })
    }

    fn has_provider(&self, provider: &str) -> bool {
        self.providers.contains_key(provider)
    }

    fn get(&self, provider: &str, model: &str) -> Option<ModelInfo> {
        self.providers.get(provider)?.get(model).copied()
    }
}

/// A provider entry's `models`, read from its text, or none when either is not that shape.
/// The document is read one level at a time: as one `Value` tree it takes many times its size.
fn provider_models<'a, M>(provider: &'a RawValue) -> M
where
    M: Deserialize<'a> + Default,
{
    serde_json::from_str::<HashMap<String, &RawValue>>(provider.get())
        .ok()
        .and_then(|entry| serde_json::from_str(entry.get("models")?.get()).ok())
        .unwrap_or_default()
}

fn parse_models(provider: &RawValue) -> HashMap<String, ModelInfo> {
    provider_models::<HashMap<String, &RawValue>>(provider)
        .into_iter()
        .map(|(id, entry)| {
            let entry: Value = serde_json::from_str(entry.get()).unwrap_or_default();
            (id, parse_model(&entry))
        })
        .collect()
}

fn parse_model(entry: &Value) -> ModelInfo {
    ModelInfo {
        price: entry.get("cost").and_then(parse_price),
        context: parse_limit(entry, "context"),
        input_limit: parse_limit(entry, "input"),
    }
}

/// `limit.<name>` as a token count; `None` when missing, malformed or 0.
fn parse_limit(entry: &Value, name: &str) -> Option<u64> {
    entry
        .get("limit")
        .and_then(|limit| limit.get(name))
        .and_then(Value::as_u64)
        .filter(|tokens| *tokens > 0)
}

fn parse_price(cost: &Value) -> Option<Price> {
    Some(Price {
        input: micro_usd(cost.get("input")?)?,
        output: micro_usd(cost.get("output")?)?,
        cache_read: cost.get("cache_read").and_then(micro_usd),
    })
}

/// USD per 1M tokens to micro-USD per 1M tokens; `None` unless a finite number >= 0.
fn micro_usd(usd: &Value) -> Option<u64> {
    MicroUsd::from_usd(usd.as_f64()?).map(|micro| micro.0)
}

/// A cheap-to-clone handle on the published Catalog. Empty until a catalog is published.
#[derive(Debug, Clone)]
pub struct ModelCatalog {
    /// Each Provider Profile's models.dev mapping.
    providers: Arc<RwLock<Arc<ProviderTable>>>,
    current: Arc<RwLock<Option<Arc<Catalog>>>>,
    /// Models already warned as missing from the published catalog.
    warned: Arc<Mutex<HashSet<String>>>,
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self::empty()
    }
}

impl ModelCatalog {
    /// A handle that resolves the built-in Provider Profiles' mappings.
    pub fn empty() -> Self {
        Self::with_providers(ProviderTable::built_in())
    }

    /// A handle whose lookups resolve each Provider Profile's mapping from `providers`.
    pub fn with_providers(providers: ProviderTable) -> Self {
        Self {
            providers: Arc::new(RwLock::new(Arc::new(providers))),
            current: Arc::new(RwLock::new(None)),
            warned: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Replaces the Provider Table lookups resolve mappings from (`/reload`); every clone of the
    /// handle sees it, so prices and windows follow an edited `models_dev` mapping.
    pub(crate) fn replace_providers(&self, providers: ProviderTable) {
        *self
            .providers
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(providers);
    }

    fn providers(&self) -> Arc<ProviderTable> {
        self.providers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    // review-decision: `loaded` is the planned public constructor (design.md "Handle", plan T3) that tests use to get a published handle in one step; production starts from `empty()` and the refresh calls `publish`. ADR-0003 forbids asserting on private fields or `cfg(test)`-only counters, not a public constructor that only tests call. Reconsider if the handle's interface is redesigned.
    pub fn loaded(catalog: Catalog) -> Self {
        let handle = Self::empty();
        handle.publish(catalog);
        handle
    }

    /// Replaces the published catalog; every clone of the handle sees it. Warns once for each
    /// models.dev provider a profile maps to that the catalog lacks.
    pub(crate) fn publish(&self, catalog: Catalog) {
        let catalog = Arc::new(catalog);
        self.warn_missing_providers(&catalog);
        let mut current = self.current.write().unwrap_or_else(PoisonError::into_inner);
        *current = Some(catalog);
    }

    fn warn_missing_providers(&self, catalog: &Catalog) {
        let providers = self.providers();
        let mut missing = BTreeSet::new();
        for kind in ProviderKind::all(&providers) {
            for provider in kind.models_dev(&providers) {
                if !catalog.has_provider(&provider) {
                    missing.insert(provider);
                }
            }
        }
        for provider in missing {
            tracing::warn!(provider, "models.dev provider is not in the catalog");
        }
    }

    /// The model's info from the first models.dev provider in its profile's mapping that has it.
    /// Warns once per model when the published catalog has none of them.
    pub fn lookup(&self, model: &ModelId) -> Option<ModelInfo> {
        let catalog = self
            .current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        let providers = self.providers();
        let kind = ProviderKind::resolve(&model.provider(), &providers)?;
        for provider in kind.models_dev(&providers) {
            if let Some(info) = catalog.get(&provider, model.model()) {
                return Some(info);
            }
        }
        self.warn_missing_model(model);
        None
    }

    fn warn_missing_model(&self, model: &ModelId) {
        let first = self
            .warned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(model.to_string());
        if first {
            tracing::warn!(
                %model,
                "model is not in the catalog for its Provider Profile's models.dev mapping"
            );
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod claude_agent_tests {
    use super::*;

    const DOC: &[u8] = br#"{
        "anthropic":{"models":{"claude-opus-5-5":{"cost":{"input":5,"output":25},"limit":{"context":200000}}}},
        "claude-agent":{"models":{"opus":{"cost":{"input":1,"output":2},"limit":{"context":9}}}}}"#;

    fn catalog() -> ModelCatalog {
        ModelCatalog::loaded(Catalog::parse(DOC).unwrap())
    }

    #[test]
    fn a_claude_agent_model_takes_its_window_and_price_from_models_dev_anthropic() {
        let info = catalog()
            .lookup(&"claude-agent/claude-opus-5-5".parse().unwrap())
            .unwrap();
        assert_eq!(info.context, Some(200_000));
        assert_eq!(info.price.unwrap().input, 5_000_000);
    }

    #[test]
    fn a_claude_code_alias_has_no_window_or_price_even_when_the_document_names_it() {
        assert_eq!(
            catalog().lookup(&"claude-agent/opus".parse().unwrap()),
            None
        );
    }
}

#[cfg(test)]
mod reload_tests {
    use super::*;
    const DOC: &[u8] = br#"{
        "first":{"models":{"m":{"cost":{"input":1,"output":2},"limit":{"context":100}}}},
        "second":{"models":{"m":{"cost":{"input":3,"output":4},"limit":{"context":200}}}}}"#;

    fn table(models_dev: &str) -> ProviderTable {
        let raw: toml::Table = toml::from_str(&format!(
            "[cf]\nurl = \"https://gateway.example/v1\"\nendpoint = \"responses\"\ncredential = \"T\"\nmodels_dev = [\"{models_dev}\"]\n"
        ))
        .unwrap();
        ProviderTable::parse_with_overrides(Some(&raw), None, None).unwrap()
    }

    #[test]
    fn a_replaced_table_changes_which_prices_and_windows_a_lookup_finds() {
        let catalog = ModelCatalog::with_providers(table("first"));
        catalog.publish(Catalog::parse(DOC).unwrap());
        let handle = catalog.clone();
        let model: ModelId = "cf/m".parse().unwrap();
        assert_eq!(catalog.lookup(&model).unwrap().context, Some(100));

        handle.replace_providers(table("second"));

        assert_eq!(catalog.lookup(&model).unwrap().context, Some(200));
    }
}

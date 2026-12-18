//! The Model Catalog: per-model prices and context windows from models.dev.
//! Pure core (`Catalog::parse`, `Price::estimate`) plus a cheap-to-clone handle
//! the Agent reads. It imports no Agent or UI types.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use serde::Deserialize;
use serde_json::Value;

use crate::config::{LEGACY_OPENAI_PROVIDER, ModelId, OPENROUTER_PROVIDER};
use crate::provider::types::{MicroUsd, TokenCounts};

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

/// Models of the supported Provider Profiles, parsed from models.dev `api.json`.
#[derive(Debug, Default)]
pub struct Catalog {
    openai: HashMap<String, ModelInfo>,
    openrouter: HashMap<String, ModelInfo>,
}

#[derive(Deserialize)]
struct RawDocument {
    openai: Option<Value>,
    openrouter: Option<Value>,
}

impl Catalog {
    /// Keeps only the `openai` and `openrouter` providers. A bad entry yields
    /// `None` fields; only an unparseable document is an error.
    pub fn parse(bytes: &[u8]) -> Result<Self, CatalogError> {
        let doc: RawDocument = serde_json::from_slice(bytes)?;
        Ok(Self {
            openai: doc.openai.as_ref().map(parse_models).unwrap_or_default(),
            openrouter: doc
                .openrouter
                .as_ref()
                .map(parse_models)
                .unwrap_or_default(),
        })
    }

    fn get(&self, model: &ModelId) -> Option<ModelInfo> {
        let provider = model.provider();
        let models = match provider.as_str() {
            LEGACY_OPENAI_PROVIDER => &self.openai,
            OPENROUTER_PROVIDER => &self.openrouter,
            // Only the built-in profiles have models.dev data until configured profiles map to it;
            // `claude-agent` is a plan, not a per-token price, and Claude Code owns the window.
            _ => return None,
        };
        models.get(model.model()).copied()
    }
}

fn parse_models(provider: &Value) -> HashMap<String, ModelInfo> {
    let Some(models) = provider.get("models").and_then(Value::as_object) else {
        return HashMap::new();
    };
    models
        .iter()
        .map(|(id, entry)| (id.clone(), parse_model(entry)))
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
#[derive(Debug, Clone, Default)]
pub struct ModelCatalog {
    current: Arc<RwLock<Option<Arc<Catalog>>>>,
}

impl ModelCatalog {
    pub fn empty() -> Self {
        Self::default()
    }

    // review-decision: `loaded` is the planned public constructor (design.md "Handle", plan T3) that tests use to get a published handle in one step; production starts from `empty()` and the refresh calls `publish`. ADR-0003 forbids asserting on private fields or `cfg(test)`-only counters, not a public constructor that only tests call. Reconsider if the handle's interface is redesigned.
    pub fn loaded(catalog: Catalog) -> Self {
        let handle = Self::empty();
        handle.publish(catalog);
        handle
    }

    /// Replaces the published catalog; every clone of the handle sees it.
    pub(crate) fn publish(&self, catalog: Catalog) {
        let mut current = self.current.write().unwrap_or_else(PoisonError::into_inner);
        *current = Some(Arc::new(catalog));
    }

    pub fn lookup(&self, model: &ModelId) -> Option<ModelInfo> {
        let catalog = self
            .current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        catalog.get(model)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod claude_agent_tests {
    use super::*;

    #[test]
    fn claude_agent_models_have_no_price_or_window_even_when_the_document_names_them() {
        let doc = br#"{"openai":{"models":{"opus":{"cost":{"input":1,"output":2},"limit":{"context":9}}}},
            "claude-agent":{"models":{"opus":{"cost":{"input":1,"output":2},"limit":{"context":9}}}}}"#;
        let catalog = ModelCatalog::loaded(Catalog::parse(doc).unwrap());
        assert!(catalog.lookup(&"openai/opus".parse().unwrap()).is_some());
        assert_eq!(catalog.lookup(&"claude-agent/opus".parse().unwrap()), None);
    }
}

//! The `[cloudflare]` config table: the Cloudflare AI Gateway endpoint.

use serde::Deserialize;
use url::Url;

/// The Cloudflare AI Gateway endpoint, parsed once from `[cloudflare] url`: an absolute `https`
/// URL with any trailing `/` removed, so `{base_url}/responses` joins cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawCloudflare")]
pub struct CloudflareConfig {
    url: Url,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCloudflare {
    url: String,
}

impl TryFrom<RawCloudflare> for CloudflareConfig {
    type Error = String;

    fn try_from(raw: RawCloudflare) -> Result<Self, Self::Error> {
        let invalid = |why: &str| format!("[cloudflare] url '{}' {why}", raw.url);
        let url = Url::parse(&raw.url).map_err(|err| invalid(&format!("is not valid: {err}")))?;
        if url.scheme() != "https" || url.host_str().is_none() {
            return Err(invalid("must be an absolute https URL"));
        }
        Ok(Self { url })
    }
}

impl CloudflareConfig {
    /// The endpoint without a trailing slash.
    pub fn base_url(&self) -> &str {
        self.url.as_str().trim_end_matches('/')
    }
}

/// The Cloudflare catalog, in picker order.
// T11 wires this into `models_for_provider`.
#[allow(dead_code)]
pub(super) const MODELS: &[&str] = &[
    "moonshotai/kimi-k3.1-pro",
    "moonshotai/kimi-k3",
    "anthropic/claude-opus-5.5",
    "anthropic/claude-sonnet-5.5",
    "anthropic/claude-fable-5.1",
    "anthropic/claude-haiku-5.5",
    "openai/gpt-6-luna",
    "google/gemini-4-argon",
    "xai/grok-4.7",
    "z-ai/glm-5.3",
    "@cf/zai-org/glm-5.3-flash",
    "xiaomi/mimo-v2.6-pro",
    "@cf/qwen/qwen3.8-27b",
    "@cf/deepseek-ai/deepseek-v4-pro-0813",
    "deepseek-ai/deepseek-v4.1-flash-1017",
    "minimax/m3",
    "minimax/m3.1-flash",
];

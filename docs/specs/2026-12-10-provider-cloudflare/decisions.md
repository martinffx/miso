# Unattended Decisions

Decisions taken during the unattended spec-loop run, for review in the PR.

## T9: tests cannot point a CloudflareConfig at the http mock server, nor reach the catalog

- **Answer:** `CloudflareProvider::new(token, &CloudflareConfig)` delegates to a private `with_base_url(token, &str)` that does all construction; the child test module calls `with_base_url` with the wiremock URL (plus a path prefix). `CloudflareConfig` keeps its https-only invariant (no test constructor, no loopback http). `config::cloudflare` becomes `pub(crate) mod` and `MODELS` becomes `pub(crate)` so the provider test can check every `RESPONSES_MODELS` entry is in the catalog. T9 owns these two visibility-only edits in `src/config.rs` and `src/config/cloudflare.rs`.
- **Why:** A test-only http config would break the type's invariant (ADR-0003; `src/config/cloudflare.rs:26-27`). The precedent for an endpoint override sits on the provider (`OpenAiProvider::for_api_key_at`, `src/provider/openai.rs:155-165`). Config tests importing provider would reverse the layer direction.
- **Source:** Loop batch 2

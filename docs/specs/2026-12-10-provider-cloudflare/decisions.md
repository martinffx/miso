# Unattended Decisions

Decisions taken during the unattended spec-loop run, for review in the PR.

## T9: tests cannot point a CloudflareConfig at the http mock server, nor reach the catalog

- **Answer:** `CloudflareProvider::new(token, &CloudflareConfig)` delegates to a private `with_base_url(token, &str)` that does all construction; the child test module calls `with_base_url` with the wiremock URL (plus a path prefix). `CloudflareConfig` keeps its https-only invariant (no test constructor, no loopback http). `config::cloudflare` becomes `pub(crate) mod` and `MODELS` becomes `pub(crate)` so the provider test can check every `RESPONSES_MODELS` entry is in the catalog. T9 owns these two visibility-only edits in `src/config.rs` and `src/config/cloudflare.rs`.
- **Why:** A test-only http config would break the type's invariant (ADR-0003; `src/config/cloudflare.rs:26-27`). The precedent for an endpoint override sits on the provider (`OpenAiProvider::for_api_key_at`, `src/provider/openai.rs:155-165`). Config tests importing provider would reverse the layer direction.
- **Source:** Loop batch 2

## T11: "raise MIN_SUPPORTED to this release's version" has no version to raise to

- **Answer:** `MIN_SUPPORTED` stays `"0.1.0"` (`src/protocol.rs:31`). No release has shipped (no tags; `CHANGELOG.md` only `[Unreleased]`), so `"0.1.0"` already equals the package version and no older peer exists to lock out. A guessed future version would make every build refuse its own daemon (`src/client/hello.rs:62-68`; `this_build_is_at_or_above_its_own_minimum_supported` would fail). Before merge, re-check `git ls-remote --tags origin`: if a `vX.Y.Z` tag exists, this decision no longer holds and goes back to the human. A mechanism for raising `MIN_SUPPORTED` when a commit cannot know the next version is filed as a follow-up.
- **Why:** Versions are bumped only by release-plz (ADR-0006); `ProviderKind::Cloudflare` does reach the TUI (`ProviderStatus`, Session `ModelId`), so the agent-daemon T33 rule applies once releases exist.
- **Source:** Loop batch 3

## Review round 1: T9 visibility widening reverted

- **Answer:** The `pub(crate) mod cloudflare` / `pub(crate) const MODELS` widening from T9 is reverted (`mod cloudflare`, `pub(super) const MODELS`). The provider test `every_responses_model_is_in_the_catalog` now reads the catalog through `config::models_for_provider(CLOUDFLARE_PROVIDER)`. The `with_base_url` part of T9 stays as is.
- **Source:** Review round 1

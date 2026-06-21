# Implementation Plan: OpenRouter Responses Client

## Goal

Move OpenRouter onto a shared reqwest-based Responses endpoint client, then remove the duplicate provider HTTP stack and tighten the adjacent Cargo/build verification changes that fall out of that refactor.

## Phase 1: Shared Responses ProviderClient Foundation

### T1: Extract shared Responses transport and backend policy module
**Inputs:**
- Approved design at `docs/specs/2026-06-21-openrouter-responses-client/design.md`
- Current Responses implementation in `src/provider/openai.rs`
- Provider glossary in `src/provider/CONTEXT.md`

**Description:**
Create a dedicated shared provider module for the Responses endpoint family. Move generic request/stream responsibilities out of `openai.rs`: shared request types, SSE frame decoding, terminal-event handling, non-success error parsing, and a backend-policy shape that can describe endpoint URL, tracing label, model normalization, default instructions, and per-request headers. Keep the `Provider` trait unchanged and do not migrate provider adapters in this task.

**Files:**
- Create: `src/provider/responses_client.rs`
- Modify: `src/provider/mod.rs`
- Modify: tests currently embedded in `src/provider/openai.rs` that belong to the shared Responses client

**Validation:**
- Shared Responses request serialization is tested independently of OpenAI adapter logic
- Shared SSE decoding and terminal-event parsing are tested in the new module
- Shared non-success error parsing remains covered by unit tests
- `Provider` trait and provider factory surface remain unchanged after extraction

### T2: Rewire OpenAI adapters onto the shared Responses client
**Inputs:**
- T1 shared Responses client
- Existing OpenAI backend/auth behavior in `src/provider/openai.rs`
- Existing OpenAI provider tests

**Description:**
Refactor `OpenAiProvider` so it becomes a provider-profile adapter over the shared Responses client. Preserve OpenAI-specific responsibilities: public API vs ChatGPT Codex backend selection, OAuth refresh behavior, model normalization for `openai/` prefixes, Codex default instructions, and backend-specific headers. Do not change the provider-facing `ProviderEvent` contract.

**Files:**
- Modify: `src/provider/openai.rs`
- Modify: related tests in `src/provider/openai.rs`

**Validation:**
- OpenAI public API still targets `/v1/responses`
- ChatGPT Codex still targets `/backend-api/codex/responses`
- `openai/` model prefix normalization remains OpenAI-only
- OAuth refresh and 401 retry behavior remain covered by tests
- OpenAI provider still emits only normalized `ProviderEvent`s

## Phase 2: OpenRouter Migration And Dependency Removal

### T3: Move OpenRouter onto the shared Responses endpoint path
**Inputs:**
- T1 shared Responses client
- T2 OpenAI adapter pattern
- Current OpenRouter behavior in `src/provider/openrouter.rs`
- Approved shared-endpoint decision in the design

**Description:**
Replace the `async-openai` Chat Completions implementation with an OpenRouter provider-profile adapter that uses the shared Responses client. Keep OpenRouter-specific behavior narrow: base URL selection, API-key validation, model passthrough, and any OpenRouter-only headers or event-parser variations required by real Responses streaming behavior. Do not introduce a broader generic provider abstraction.

**Files:**
- Modify: `src/provider/openrouter.rs`
- Modify: `src/provider/factory.rs`
- Modify: related tests in `src/provider/openrouter.rs`

**Validation:**
- OpenRouter targets `https://openrouter.ai/api/v1/responses`
- OpenRouter model IDs pass through unchanged
- Missing OpenRouter credentials still fail before the first request
- OpenRouter provider emits only normalized `ProviderEvent`s
- Tests cover OpenRouter Responses request construction and streamed event normalization

### T4: Remove `async-openai` and close the duplicate provider stack
**Inputs:**
- T3 OpenRouter migration complete
- Current dependency graph in `Cargo.toml` and `Cargo.lock`
- `cargo tree --duplicates` as the structural acceptance signal

**Description:**
Remove `async-openai` and any direct dependency surface that only existed for the old OpenRouter Chat Completions path. Update the lockfile accordingly. Keep the provider factory and crate exports coherent after the removal.

**Files:**
- Modify: `Cargo.toml`
- Modify: `Cargo.lock`
- Modify: any provider module imports or exports affected by the dependency removal

**Validation:**
- `async-openai` is absent from `Cargo.toml`
- `async-openai` is absent from `Cargo.lock`
- Duplicate `reqwest` versions introduced by `async-openai` are removed from `cargo tree --duplicates`
- Provider factory and startup tests still compile against the same top-level provider seam

## Phase 3: Cargo Hygiene And Release Profile Cleanup

### T5: Trim broad Cargo features and remove unused dependencies
**Inputs:**
- Current dependency declarations in `Cargo.toml`
- Direct code usage across `src/` and `tests/`
- Design constraints that keep Auth behavior intact and avoid provider feature gates

**Description:**
Reduce Cargo feature breadth and dependency weight without changing product scope. Trim `tokio/full` to the minimal tested feature set, disable unnecessary `reqwest` defaults where safe, and remove clearly unused dependencies such as `reqwest-retry` if implementation confirms no remaining usage. Keep Auth's blocking and async HTTP paths intact.

**Files:**
- Modify: `Cargo.toml`
- Modify: `Cargo.lock`

**Validation:**
- Tokio features match actual runtime/test usage rather than `full`
- Reqwest feature selection is explicit and no broader than required
- Unused dependencies removed in this task are absent from the manifest and lockfile
- No OpenAI, OpenRouter, or Auth tests fail because a required feature was trimmed

### T6: Add conservative release profile hygiene
**Inputs:**
- Approved design scope for low-risk release tuning
- Existing `Cargo.toml`

**Description:**
Add explicit release-profile settings that improve build intent without depending on platform-specific linker configuration. Keep this to standard Cargo profile settings only. Do not introduce nightly-only behavior, custom linker flags, or machine-specific assumptions.

**Files:**
- Modify: `Cargo.toml`
- Create: `.cargo/config.toml` only if a low-risk shared Cargo setting is justified and not linker-specific

**Validation:**
- Release profile settings are explicit in version-controlled config
- No platform-specific linker or toolchain assumptions are introduced
- Normal development and test commands still work with the updated profile/config setup

## Phase 4: Build Verification And Stabilization

### T7: Add a basic Rust CI workflow
**Inputs:**
- Approved design scope for basic CI
- Current repo root configuration files (`rustfmt.toml`, `clippy.toml`, `Cargo.toml`)

**Description:**
Create a minimal GitHub Actions workflow that verifies the Rust project on pull requests and pushes. Keep the workflow conventional and low-maintenance. Prefer a basic gate that checks compilation and tests rather than turning CI into a release pipeline.

**Files:**
- Create: `.github/workflows/rust.yml`

**Validation:**
- CI runs on the standard repository events chosen by the plan
- CI installs Rust using a conventional action/setup path
- CI runs the agreed basic Rust verification commands
- The workflow does not attempt release, packaging, or deployment steps

### T8: Run end-to-end verification and close regressions
**Inputs:**
- T1 through T7 complete
- Existing provider, startup, and agent-loop tests
- `cargo tree --duplicates` as the structural acceptance check

**Description:**
Run the full quality gates for this slice, fix any regressions exposed by the provider migration or Cargo cleanup, and confirm that the dependency graph now reflects the intended simplification. This task is for stabilization only, not for adding new scope.

**Files:**
- Modify: implementation or test files only as needed to fix regressions uncovered by verification

**Validation:**
- `cargo check` passes
- `cargo test` passes
- `cargo fmt --check` passes if formatting is part of the final verification command set
- `cargo tree --duplicates` reflects removal of the old duplicate provider stack
- OpenAI and OpenRouter startup/provider behavior still pass their relevant tests after the graph cleanup

# OpenRouter Responses Client

Status: approved for planning

## Problem

Miso's current Rust build graph is heavier than necessary for the product surface it ships today. The largest avoidable cost is in the provider layer, where Miso already has a hand-written OpenAI `Responses Endpoint` path but still pulls in `async-openai` for OpenRouter chat completions. That leaves the build with two HTTP client stacks and duplicate `reqwest` versions.

The user wants a single implementation slice centered on replacing OpenRouter's `async-openai` path with a shared reqwest-based Responses client, while also taking the adjacent build-graph cleanup that falls out of that change without turning this into a runtime-performance project.

## Scope

**In scope:**
- Remove `async-openai` from the dependency graph.
- Move OpenRouter from Chat Completions over to the shared `Responses Endpoint` shape.
- Introduce a shared `Responses ProviderClient` seam inside the provider layer.
- Keep OpenAI and OpenRouter as separate `Provider Profile` adapters over shared Responses transport behavior.
- Trim broad or default Cargo feature selections where current code does not require them.
- Remove clearly unused build/runtime dependencies discovered during implementation.
- Add a basic CI workflow for Rust verification.
- Add conservative release profile hygiene that does not rely on platform-specific linker tuning.
- Use dependency-graph shape, especially duplicate stack removal, as the primary acceptance signal.

**Out of scope:**
- Runtime performance profiling or general Miso performance work.
- Auth and OAuth redesign.
- Replacing `jsonwebtoken` or changing JWT validation behavior.
- Provider feature gates such as compiling OpenRouter only behind a Cargo feature.
- Platform-specific linker tuning, nightly-only build tricks, or custom toolchain hacks.
- Broader build-system changes unrelated to the Rust crate graph.
- CI release pipelines, publishing, packaging, or deployment automation.

## User Stories

**US-1: Reduce duplicate provider build weight**
- As a maintainer, I want OpenAI and OpenRouter to share one Responses transport path, so that the crate graph no longer carries both the hand-written `reqwest` path and the `async-openai` stack.
- Given the provider layer is built, when I inspect the dependency graph, then `async-openai` is gone and the duplicated `reqwest` split caused by it is removed.
- Priority: must.

**US-2: Keep provider behavior intact at the product boundary**
- As a user, I want OpenAI and OpenRouter streaming responses to keep working after the build optimisation, so that internal graph cleanup does not change product behavior.
- Given either provider is selected, when Miso streams a response, then the agent still receives normalized `ProviderEvent`s with text, terminal completion, and error behavior.
- Priority: must.

**US-3: Keep one normal build of Miso**
- As a maintainer, I want all supported `Provider Profile`s to remain available in the default build, so that build optimisation does not complicate packaging or the test matrix.
- Given I build Miso normally, when compilation completes, then OpenAI and OpenRouter support are both present without extra Cargo feature flags.
- Priority: must.

**US-4: Add basic build verification**
- As a maintainer, I want a basic CI workflow, so that dependency and feature changes have an automated correctness gate.
- Given a change to Cargo configuration or provider internals, when CI runs, then the repo performs basic Rust verification before merge.
- Priority: should.

**US-5: Make release settings explicit without over-tuning**
- As a maintainer, I want conservative release profile settings checked into the repo, so that release behavior is intentional without committing to platform-specific build tricks.
- Given a release build, when Cargo uses the release profile, then the chosen release settings are explicit and documented in the manifest.
- Priority: should.

## Constraints

- The product remains a single Rust crate.
- The provider layer vocabulary in `src/provider/CONTEXT.md` is canonical: `Provider Profile`, `Backend`, `Endpoint`, `ProviderClient`, `Responses Endpoint`, and `Responses ProviderClient` must remain distinct.
- `Provider` is the seam consumed by the Agent; this build optimisation must not move provider behavior into the Agent or UI.
- OpenAI public API, ChatGPT Codex OAuth flow, and OpenRouter must remain separate backend/auth configurations even if they share a Responses transport shape.
- Auth crypto behavior is out of scope.
- The accepted optimisation signal is dependency graph structure, not wall-clock benchmark numbers.
- Basic CI must stay conventional and low-maintenance.
- Release tuning must avoid platform-specific linker assumptions.

## Context

### Current provider architecture is split between two endpoint families

- `src/provider/openai.rs` already contains a hand-written Responses implementation.
- It defines request mapping, SSE decoding, event parsing, non-success error handling, backend-specific headers, and OpenAI backend selection.
- `src/provider/openrouter.rs` still uses `async-openai` and the Chat Completions streaming API.

Implication:
- Miso already has a real Responses implementation, but it is trapped inside the OpenAI provider module instead of living at a shared seam.

### The current graph carries duplicate HTTP client stacks

- `Cargo.toml` depends directly on `reqwest = 0.13` and indirectly on `reqwest = 0.12` through `async-openai = 0.28`.
- `cargo tree --duplicates` shows duplicate `reqwest` versions and their surrounding transitive stacks.

Implication:
- Removing `async-openai` is the highest-leverage graph reduction available in the current codebase.

### OpenRouter supports Responses

- OpenRouter's public quick-start emphasizes `/api/v1/chat/completions`.
- Its OpenAPI spec also includes `POST /responses` and documents streaming and non-streaming OpenResponses behavior.

Implication:
- The best structural design is not to preserve OpenRouter's current Chat Completions shape. It is to move OpenRouter onto the same Responses endpoint family already used by OpenAI.

### Cargo configuration is broad today

- `tokio` uses `features = ["full"]`.
- `reqwest` is enabled with direct features but without disabling defaults.
- `reqwest-retry` is declared but repository searches show no Rust usage.
- There is no `.cargo/config.toml`, no CI workflow, and no pinned toolchain file.

Implication:
- There is room for conservative feature and tooling cleanup, but the provider graph refactor is still the center of gravity.

### Auth uses both async and blocking HTTP paths

- `src/auth/openai_oauth.rs` uses `reqwest::blocking::Client` for JWKS fetch and token exchange and `reqwest::Client` in async refresh paths.
- `jsonwebtoken` is used for JWT validation and is covered by tests.

Implication:
- Auth is not a safe place to pursue build-weight wins in this slice.

## Architecture

Use Approach 2: shared `Responses ProviderClient`.

### Component structure

The effectful edge remains the provider layer.

Modules after the change:

- `Provider` trait: unchanged top-level seam consumed by the Agent.
- `OpenAiProvider`: provider-profile adapter that owns OpenAI-specific auth behavior and backend selection.
- `OpenRouterProvider`: provider-profile adapter that owns OpenRouter-specific auth/config behavior.
- `Responses ProviderClient`: shared transport-and-streaming module for any backend that speaks the Responses endpoint family.

The `Responses ProviderClient` is the deep module in this design. Deleting it would force request building, SSE decoding, error parsing, and stream normalization back into multiple provider adapters. That means it earns its seam.

### Shared client responsibility

The shared `Responses ProviderClient` should own:

- request submission to a configured Responses endpoint URL
- common request serialization for prompt input where the endpoint contract is shared
- SSE frame buffering and parsing
- terminal event detection
- normalized `ProviderEvent` emission
- non-success HTTP body parsing and conversion into `ProviderError`

### Provider-profile adapter responsibility

The provider-profile adapters should own only backend policy and credential concerns:

- base URL selection
- auth header construction
- backend-specific extra headers
- backend-specific model normalization policy
- backend-specific default instructions or request fields
- backend-specific event parsing only if real wire divergence appears during implementation

### Backend policy model

The shared client should be configured by a backend policy value rather than by open-coded branching in each caller.

The policy should cover:

- backend label for tracing
- Responses endpoint URL
- model normalization rule
- default instructions rule
- request headers rule

This keeps one shared client while preserving separate `Backend` identities for OpenAI public API, ChatGPT Codex, and OpenRouter.

### Scope control on abstractions

Do not introduce a generic provider super-client beyond Responses.

Why:
- There are now multiple adapters only for the Responses endpoint family.
- There are not multiple active endpoint families worth abstracting more broadly.
- A larger abstraction would fail the deletion test and become a pass-through.

## API Design

This slice does not add user-facing Miso commands or product APIs.

The relevant API design is the external provider boundary.

### Shared endpoint target

- OpenAI public API: `POST /v1/responses`
- ChatGPT Codex backend: `POST /backend-api/codex/responses`
- OpenRouter: `POST /api/v1/responses`

### Stream normalization contract

The `Responses ProviderClient` must continue producing only normalized provider-layer outputs:

- `ProviderEvent::TextDelta`
- `ProviderEvent::Done { stop_reason }`
- `ProviderEvent::Error`

Provider adapters must not leak raw Responses SSE payloads across the `Provider` seam.

### Compatibility rule

If OpenRouter Responses streaming differs from OpenAI in event details, the design should preserve the shared transport/SSE client and allow a backend-specific event parser behind the same `Responses ProviderClient` seam rather than reverting to endpoint-family duplication.

## Data Model

There is no product data-schema migration in this slice.

The persisted configuration surfaces affected are:

- `Cargo.toml` dependency list and feature flags
- optional `.cargo/config.toml` only if a low-risk configuration is justified
- `.github/workflows/*` for basic CI verification

No runtime session, auth, or user-facing persisted data format changes are required.

## Trade-offs

### Approach 1: Cargo hygiene only

Pros:
- very small implementation surface
- low behavioral risk

Cons:
- leaves the heaviest avoidable graph duplication in place
- preserves split provider endpoint implementations

Why it loses:
- it improves symptoms without removing the main structural cause

### Approach 2: Shared Responses ProviderClient

Pros:
- removes `async-openai`
- aligns OpenAI and OpenRouter around one shared endpoint family
- creates a deep reusable provider seam already justified by two adapters
- keeps product packaging simple with no provider feature gates

Cons:
- touches provider internals rather than Cargo metadata alone
- requires careful compatibility testing around OpenRouter Responses streaming

Why it wins:
- it delivers the largest graph reduction while improving provider architecture instead of just trimming around it

### Approach 3: Aggressive build overhaul

Pros:
- can produce the leanest or most tuned build setup

Cons:
- expands scope into feature gating, linker tuning, and higher-maintenance build policy
- violates the agreed low-risk posture

Why it loses:
- it optimizes beyond the accepted problem statement and adds avoidable complexity

## Open Questions

- None at the spec level.

Implementation assumption to validate with tests:
- OpenRouter's Responses endpoint is sufficiently compatible with the shared request and streaming model to live behind the same `Responses ProviderClient`, with backend policy differences limited to configuration and, if necessary, a narrow event-parser variation.

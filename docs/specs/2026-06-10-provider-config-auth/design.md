# Provider Transport Refactor

Status: approved
Scope: concrete provider IDs, auth-store migration, and a custom OpenAI Responses transport using `reqwest-middleware`

## Problem

Miso's current provider layer mixes two different concepts:
- the user-facing provider selection in config
- the HTTP backend and auth mode needed to talk to that provider

That ambiguity allowed `openai` plus OAuth credentials to use the public OpenAI Chat Completions API instead of the ChatGPT Codex backend. The result is a broken OpenAI OAuth path with opaque `429 Too Many Requests` failures and poor diagnostics.

The current OpenAI and OpenRouter implementations also depend on `async-openai`, which collapses streaming failures into weak error messages that drop response headers and bodies.

## Scope

**In scope:**
- Replace ambiguous provider config with concrete provider IDs
- Remove provider auth config tables from `config.toml`
- Remove top-level `api_key` and `endpoint` config fields
- Default provider becomes `openai_oauth`
- Keep `miso auth openai` as the user-facing OpenAI OAuth command
- Store OpenAI OAuth credentials under `openai_oauth` in `auth.json`
- Migrate legacy auth store key `openai` to `openai_oauth`
- Implement custom OpenAI Responses streaming with `reqwest-middleware`
- Support OpenAI API-key Responses backend and OpenAI OAuth Responses backend
- Add tracing, retry middleware, and sanitized diagnostics for non-2xx failures
- Keep the external `Provider` trait and agent loop contract unchanged
- Leave OpenRouter on the current temporary implementation

**Out of scope:**
- OpenAI `completions` endpoint wrapper
- Anthropic `messages` endpoint wrapper
- Tool calling
- Prompt-cache metadata
- Custom endpoint configuration
- Silent config compatibility for `provider = "openai"`
- Removing legacy `openai` auth store key after migration in this slice
- Reworking OpenRouter transport in this slice

## User Stories

- As a ChatGPT subscriber, I want `provider = "openai_oauth"` to reliably use my stored OAuth credentials and the correct backend.
- As an API user, I want `provider = "openai_api_key"` to use `OPENAI_API_KEY` with the OpenAI Responses API.
- As a user, I want startup to fail fast when my config uses obsolete provider IDs.
- As a developer, I want provider logs to expose enough sanitized diagnostics to distinguish rate limits, entitlement failures, and wrong-backend behavior.

## Constraints

- `config.toml` remains file-backed at `~/.config/miso/config.toml`
- `auth.json` remains file-backed at `~/.local/share/miso/auth.json`
- Auth store permissions remain `0600`
- Runtime config precedence remains `env -> file`
- OpenAI API-key credentials come from `OPENAI_API_KEY`
- OpenRouter credentials come from `OPENROUTER_API_KEY` or stored OpenRouter key
- OpenAI OAuth credentials come from stored OAuth record only
- `provider` now names a concrete runtime profile, not a provider plus auth preference
- The UI and agent loop continue to consume the same `ProviderEvent` stream

## Context

Current config in `src/config.rs` still uses:
- `provider = "openai" | "openrouter"`
- `[providers.openai].auth = "oauth" | "api_key"`
- top-level `api_key`
- top-level `endpoint`

Current auth resolution in `src/auth.rs` chooses auth mode partly from config and partly from env/store content. OAuth records are stored under the key `openai`.

Current OpenAI provider logic in `src/provider/openai.rs` uses `async-openai` Chat Completions for both API-key and OAuth modes. OAuth requests therefore still target `https://api.openai.com/v1/chat/completions`.

Observed logs confirm the broken path:
- requests go to `api.openai.com`
- the stream fails with `429 Too Many Requests`
- response headers and body are not available to Miso's error mapping

OpenAI OAuth in this project is the ChatGPT/Codex-style browser OAuth flow under `auth.openai.com`, not a public OpenAI API-key flow.

## Architecture

### Provider Profiles

`provider` in config selects one concrete runtime profile:
- `openai_oauth`
- `openai_api_key`
- `openrouter`

Each provider profile determines:
- auth source
- backend base URL
- endpoint family
- model normalization rules

### Runtime Transport Model

Keep the public seam:

`Provider trait -> provider implementation -> internal provider client -> HTTP transport`

For this slice:
- `OpenAiProvider` becomes a custom Responses implementation using `reqwest-middleware`
- `OpenRouterProvider` stays temporarily on `async-openai`

### Internal Concepts

- `Provider`: user-selected LLM service profile
- `Endpoint`: API family, currently `responses`, later `completions` and `messages`
- `Backend`: concrete base URL chosen by provider profile
- `AuthMode`: credential shape, e.g. `api_key` or `oauth`
- `ProviderClient`: middleware-backed HTTP client for one provider/backend/endpoint family
- `ProviderEvent`: normalized Miso stream events
- `AuthStore`: local persisted credential store
- `AuthRecord`: one persisted credential record

## Config Design

Minimal default config:

```toml
provider = "openai_oauth"
model = "openai/gpt-5.5"
theme = ""
log_level = "info"
```

Removed from config:
- provider tables
- provider auth preference
- `api_key`
- `endpoint`

Legacy `provider = "openai"` must fail fast with migration guidance.

## Auth Design

Auth store keys:

```json
{
  "openai_oauth": {
    "type": "oauth",
    "access": "...",
    "refresh": "...",
    "expires": 1790000000000,
    "account_id": "acct_123"
  },
  "openrouter": {
    "type": "api_key",
    "key": "sk-or-..."
  }
}
```

Resolution rules:
- `openai_api_key` -> `OPENAI_API_KEY`
- `openai_oauth` -> stored `openai_oauth` OAuth record, refreshed before startup when needed
- `openrouter` -> `OPENROUTER_API_KEY`, then stored `openrouter` key

Migration rule:
- if `openai_oauth` is absent and legacy `openai` contains an OAuth record, rewrite the store so `openai_oauth` exists
- keep the legacy `openai` key in this slice; canonicalize forward without destructive cleanup

## Backend And Endpoint Design

### OpenAI Responses

The first slice standardizes OpenAI on the Responses API.

Concrete backend mapping:
- `openai_api_key` -> `POST https://api.openai.com/v1/responses`
- `openai_oauth` -> `POST https://chatgpt.com/backend-api/codex/responses`

Model behavior:
- OpenAI strips a leading `openai/` prefix before sending the request

Request shape for this slice:
- `model`
- `input`
- `stream = true`
- `store = false`
- `reasoning.effort` only when configured

No tools, instructions, output schema, or cache metadata in this slice.

### OpenRouter

OpenRouter remains on its temporary OpenAI-compatible implementation in this slice. Its transport refactor moves to the later `completions` slice.

## Streaming Design

Implement a tolerant SSE parser for text-only behavior.

Handled events:
- `response.output_text.delta` -> `ProviderEvent::TextDelta`
- `response.completed` -> `ProviderEvent::Done { stop_reason: EndTurn }`
- `response.failed` -> `ProviderEvent::Error`
- `response.incomplete` -> `ProviderEvent::Error`
- `[DONE]` terminates the stream if present

Unknown events are ignored with trace logging.

Malformed SSE or JSON should produce:
- sanitized log entry with truncated raw event data
- `ProviderError::Parse(...)`

## Middleware Design

Use `reqwest-middleware` for the new OpenAI client.

First-slice middleware stack:
- base `reqwest::Client`
- `reqwest_tracing::TracingMiddleware`
- `reqwest_retry::RetryTransientMiddleware` with standard exponential backoff, `max_retries = 3`
- custom diagnostics middleware for sanitized non-2xx logging

Retry behavior for this slice:
- start with standard retry policy
- no custom retry logic yet
- provider code must still avoid retrying after the SSE stream has started yielding semantic events

Tracing fields to add at provider level:
- `provider`
- `endpoint`
- `backend`
- `auth_mode`
- `model`

## Error Handling

UI-facing provider errors stay concise.

Examples:
- `API error: OpenAI Responses request failed: 429 Too Many Requests`
- `API error: OpenAI OAuth credentials not found; run 'miso auth openai'`

Logs must include sanitized diagnostics for non-2xx responses:
- status
- backend URL
- safe headers like `retry-after`, `x-ratelimit-*`, `x-request-id`, `cf-ray`
- truncated response body

Never log:
- `Authorization`
- OAuth tokens
- API keys
- raw auth store payloads

Config migration errors should be explicit:
- `unsupported provider 'openai'; use 'openai_oauth', 'openai_api_key', or 'openrouter'`

## Testing

Unit tests:
- default config writes `openai_oauth`
- legacy `provider = "openai"` fails with migration guidance
- auth store migration from `openai` OAuth record to `openai_oauth`
- `openai_api_key` resolution requires `OPENAI_API_KEY`
- `openai_oauth` resolution requires stored OAuth record
- OpenAI model normalization strips only `openai/`
- Responses request body maps session entries into Responses message items
- SSE parser maps `response.output_text.delta`, `response.completed`, and terminal errors correctly

Integration-ish tests:
- middleware-backed OpenAI API-key client targets `/v1/responses`
- middleware-backed OpenAI OAuth client targets `/backend-api/codex/responses`
- non-2xx responses are surfaced with status and logged safely
- factory constructs `OpenAiProvider` for both `openai_api_key` and `openai_oauth`

Full browser OAuth remains covered by focused unit tests and existing manual verification.

## Trade-offs

- Using concrete provider IDs removes ambiguity at the cost of a breaking config change.
- Keeping OpenRouter on `async-openai` temporarily reduces blast radius but leaves the transport stack mixed for one slice.
- Starting with standard retry policy favors faster delivery over perfect rate-limit semantics; custom retry behavior can follow once the Responses path is stable.

## Open Questions

None. The first slice boundary and terminology are approved.

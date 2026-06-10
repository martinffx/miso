# Provider Config And Auth

Status: draft for review
Scope: file-backed provider configuration, separate auth storage, fail-fast startup validation, and minimal auth CLI commands for `openai` and `openrouter`

## Problem

Miso currently has partial config support, but provider selection and credentials are not resolved as a first-class startup step. `main.rs` always constructs `OpenAiProvider`, `Config::load()` silently uses in-memory defaults when the config file is missing, and empty API keys are accepted until the first provider call fails.

Users need a predictable way to configure one active provider and default model, use env overrides in automation, authenticate explicitly, and fail fast when the selected provider cannot run.

## Scope

**In scope:**
- File-backed config at `~/.config/miso/config.toml`
- Create the default config file when missing, then read it
- Runtime config precedence: env overrides file
- Separate auth store at `~/.local/share/miso/auth.json`
- Credential precedence: provider API-key env var overrides auth store
- Providers: `openai`, `openrouter`
- Default active model read from config after env overrides
- Fail-fast startup validation
- Minimal `clap` CLI for `miso`, `miso auth openai`, and `miso auth openrouter`
- Browser OAuth for OpenAI via an explicit auth command
- OpenRouter API-key auth via an explicit auth command or `OPENROUTER_API_KEY`
- OpenAI API-key override via `OPENAI_API_KEY`
- OpenAI model prefix normalization at the provider edge

**Out of scope:**
- Interactive model picker
- Model catalog validation
- OpenRouter live model discovery
- OpenAI headless or device OAuth
- Multi-provider simultaneous runtime selection
- General config layering beyond env and file
- Storing OpenAI API keys in auth store for v1
- More providers than `openai` and `openrouter`

## User Stories

- **US-1:** As a user, I want Miso to create a default config file on first run so I have a concrete file to edit.
- **US-2:** As a user, I want to configure `provider` and `model` so Miso starts with my preferred LLM service and model.
- **US-3:** As a user, I want env vars to override config so scripts and temporary sessions do not mutate my config file.
- **US-4:** As a user, I want secrets stored outside config so credentials are not mixed with preferences.
- **US-5:** As a ChatGPT subscriber, I want `miso auth openai` to store OAuth credentials so Miso can use my subscription.
- **US-6:** As an OpenRouter user, I want `miso auth openrouter` to store an API key so I can use OpenRouter models.
- **US-7:** As a user, I want startup to fail fast with actionable errors when the selected provider cannot run.

## Constraints

- Config file path is `~/.config/miso/config.toml`.
- Auth store path is `~/.local/share/miso/auth.json`.
- Auth store permissions must be `0600`.
- Runtime config precedence is `env -> file`.
- Credentials precedence is `OPENAI_API_KEY` or `OPENROUTER_API_KEY` -> auth store.
- `model` is a provider-native opaque `ModelId`.
- `provider = "openrouter"` with `model = "openai/gpt-5.5"` passes `openai/gpt-5.5` through unchanged.
- `provider = "openai"` with `model = "openai/gpt-5.5"` normalizes to `gpt-5.5` at the OpenAI provider edge.
- Startup never launches OAuth automatically.
- CLI parsing uses `clap`.

## Context

Current Miso config lives in `src/config.rs`. It has a flat `Config` with `theme`, `log_level`, `provider`, `api_key`, `endpoint`, `model`, and `reasoning_effort`. Missing files currently return `Config::default()` in memory. TOML parse and read errors already bubble to `main.rs`.

`src/main.rs` loads config, initializes tracing and theme, then always constructs `miso::provider::openai::OpenAiProvider::new(&config)`. `config.provider` is not used for provider selection.

`src/provider/openai.rs` wraps `async_openai::Client<OpenAIConfig>`. It supports a custom `endpoint`, but it does not reject an empty API key. It maps Miso entries into OpenAI chat completion messages and streams provider events back to the agent loop.

`async-openai::config::OpenAIConfig` is a transport config. It owns API base, API key, and static headers for the client crate. It is not the same domain concept as Miso's selected LLM provider.

OpenCode keeps credentials separate from config. Its auth store is JSON under local data, while config holds provider preferences. Its OpenAI subscription auth is not normal OpenAI API-key auth: it uses OAuth tokens, refresh flow, a dummy API key, custom authorization headers, optional `ChatGPT-Account-Id`, and Codex-specific endpoint behavior.

## Architecture

Use the minimal active-provider approach with clear seams but minimal implementation.

Modules:
- `config`: file-backed non-secret runtime config and env overlay
- `auth`: secret auth store, env credential resolution, OAuth and API-key auth records
- `cli`: `clap` command parsing and command dispatch
- `provider`: selected provider construction and provider-specific request normalization
- `provider::openai`: OpenAI API-key and OAuth behavior
- `provider::openrouter`: OpenRouter behavior using OpenAI-compatible transport

Functional core:
- Config parsing into typed config
- Env overlay rules
- Provider ID validation
- Model ID validation
- Auth record decoding and validation
- Provider-specific model normalization

Effectful edge:
- Reading and writing the config file
- Reading and writing the auth store
- OAuth browser callback server
- Terminal prompting for OpenRouter API key
- Constructing HTTP and provider clients
- Running the TUI

## Domain Model

Canonical terms:
- `ProviderId`: user-facing selected provider, currently `openai` or `openrouter`
- `ModelId`: provider-native opaque model string
- `ActiveModel`: the selected `ModelId` used for initial session settings
- `ProviderConfig`: non-secret provider preferences from config
- `AuthStore`: secret credential storage in local data
- `AuthRecord`: one stored credential record for one provider
- `TransportConfig`: async-openai client configuration such as API base and headers

Default config:

```toml
provider = "openai"
model = "openai/gpt-5.5"
theme = "default"
log_level = "info"

[providers.openai]
auth = "oauth"

[providers.openrouter]
auth = "api_key"
```

Auth store:

```json
{
  "openai": {
    "type": "oauth",
    "access": "...",
    "refresh": "...",
    "expires": 1790000000000,
    "account_id": "..."
  },
  "openrouter": {
    "type": "api_key",
    "key": "sk-or-..."
  }
}
```

## Config Resolution

Startup flow:
1. Compute the config path.
2. If missing, create the parent directory and write the default config.
3. Read the config file.
4. Parse TOML.
5. Apply env overrides.
6. Validate the active provider.
7. Validate that `model` is non-empty.
8. Resolve credentials for the active provider.
9. Construct the selected provider.
10. Start the TUI.

Runtime config env vars:
- `MISO_PROVIDER`
- `MISO_MODEL`
- `MISO_THEME`
- `MISO_LOG_LEVEL`
- `MISO_REASONING_EFFORT`

Credential env vars:
- `OPENAI_API_KEY`
- `OPENROUTER_API_KEY`

Env overrides are runtime-only and do not write back to config.

## Auth Resolution

OpenAI:
- If `OPENAI_API_KEY` is set, use API-key transport regardless of config auth preference.
- Else read `openai` from auth store.
- If the auth record is OAuth, use OAuth transport.
- If no usable credential exists, fail fast with instructions to run `miso auth openai` or set `OPENAI_API_KEY`.

OpenRouter:
- If `OPENROUTER_API_KEY` is set, use it.
- Else read `openrouter` API-key record from auth store.
- If no usable credential exists, fail fast with instructions to run `miso auth openrouter` or set `OPENROUTER_API_KEY`.

## Provider Behavior

OpenAI API-key path:
- Use `async_openai::config::OpenAIConfig` with the OpenAI API base.
- Normalize `model` by stripping leading `openai/` only for the OpenAI provider.
- Send the normalized model to OpenAI.

OpenAI OAuth path:
- Use the stored OAuth access token.
- Refresh the token before use when expired.
- Include `Authorization: Bearer <access>`.
- Include `ChatGPT-Account-Id` when available.
- Match OpenCode's browser OAuth flow as the reference implementation.
- If `async-openai` cannot support required OAuth endpoint and header behavior cleanly, implement a custom OpenAI OAuth transport behind the same Miso `Provider` trait.

OpenRouter path:
- Use OpenAI-compatible API base `https://openrouter.ai/api/v1`.
- Use the selected API key.
- Pass `model` through unchanged.
- Add OpenRouter headers if adopted from OpenCode: `HTTP-Referer` and `X-Title`.

## API Design

CLI uses `clap`.

Commands:

```text
miso
miso auth openai
miso auth openrouter
miso auth openrouter --api-key <key>
```

`miso`:
- Runs normal startup and the TUI.

`miso auth openai`:
- Starts browser OAuth.
- Stores the OAuth auth record under `openai`.
- Does not start the TUI.

`miso auth openrouter`:
- Prompts for an API key when `--api-key` is not provided.
- Stores the API-key auth record under `openrouter`.
- Does not start the TUI.

## Data Model

`config.toml` stores:
- Active provider
- Default active model
- UI and log config
- Provider auth preference
- Non-secret provider options, if needed later

`auth.json` stores:
- OpenAI OAuth access token
- OpenAI OAuth refresh token
- OpenAI OAuth expiry time
- OpenAI account ID when available
- OpenRouter API key

No local model catalog is persisted in v1.

## Error Handling

Fail-fast errors should name the failing subsystem and fix.

Examples:
- Missing config cannot be created: `failed to create config file at ...`
- Unsupported provider: `unsupported provider 'anthropic'; supported providers: openai, openrouter`
- Empty model: `model must not be empty`
- Missing OpenAI auth: `OpenAI credentials not found; run 'miso auth openai' or set 'OPENAI_API_KEY'`
- Missing OpenRouter auth: `OpenRouter credentials not found; run 'miso auth openrouter' or set 'OPENROUTER_API_KEY'`
- Invalid auth store JSON: `failed to parse auth store ...`
- Invalid endpoint: `provider endpoint must be HTTPS`

## Testing

Unit tests:
- Missing config writes defaults then reads them
- Env overrides file values
- Empty model fails validation
- Unsupported provider fails validation
- OpenAI model normalization strips only `openai/`
- OpenRouter model normalization passes through unchanged
- Auth store parses OAuth and API-key records
- Credential env vars override auth store
- Missing credentials produce provider-specific fail-fast errors

Integration-ish tests:
- `miso auth openrouter --api-key ...` writes `auth.json` with `0600`
- Provider factory selects the OpenAI API-key path when `OPENAI_API_KEY` is present
- Provider factory selects the OpenRouter path when `provider = "openrouter"`

OAuth browser flow should be tested with focused unit tests around token parsing, auth URL construction, and callback handling where feasible. Full browser OAuth remains manual or mocked.

## Trade-offs

Approach A wins because it ships the user-visible need with the least architecture.

Alternative B, a provider registry and model catalog seam, better matches the future picker but adds unused surface now. Clear domain naming keeps that future path open.

Alternative C, a fuller OpenCode-style provider and auth system, is too large for v1. Miso currently needs two providers, one active provider, one configured default model, and explicit auth commands.

Known limitation:
- Provider model availability is not validated locally.
- Bad or unavailable models fail on provider request.
- This is intentional because OpenRouter and OpenAI entitlements are dynamic.

## Open Questions

None currently unresolved. The main implementation risk is OpenAI OAuth transport compatibility with `async-openai`.

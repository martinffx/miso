# Cloudflare AI Gateway Provider

> **Superseded** by [`docs/specs/2026-12-17-configured-provider-profiles/design.md`](../2026-12-17-configured-provider-profiles/design.md). The hard-coded `cloudflare` Provider Profile is replaced by a configured `[providers.<name>]` entry; see `docs/providers.md`.

## Problem

- Miso reaches many vendors' models through one credential only via OpenRouter. Users who route
  model traffic through Cloudflare AI Gateway (logging, caching, Unified Billing or BYOK) have no
  way to use it from Miso.
- Cloudflare's unified API (`api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1`) solves the
  same problem OpenRouter does: one Cloudflare API token, `author/model` names across OpenAI,
  Anthropic, Google, xAI, Moonshot and others, plus Workers AI `@cf/...` models.
- Miso speaks only the Responses API. Cloudflare supports Responses for some models only; for
  example `moonshotai/kimi-k3` accepts Chat Completions only.

## Scope

- **In scope:**
  - A `cloudflare` Provider Profile on the unified endpoint, Model IDs such as
    `cloudflare/moonshotai/kimi-k3`.
  - A Chat Completions Endpoint family (Chat ProviderClient), endpoint-generic, used by the
    `cloudflare` profile.
  - A per-model Endpoint Table inside the `cloudflare` provider: Responses for models Cloudflare
    documents as Responses-capable, Chat Completions for the rest.
  - `[cloudflare] url` config (the unified endpoint base URL, account included), the token from
    `CLOUDFLARE_API_TOKEN` or the auth store, `miso auth cloudflare` / `miso auth logout cloudflare`.
  - A static catalog: the OpenRouter list translated to Cloudflare names.
  - `ProviderPool` builds lazily switched providers from the startup config and owns the provider
    statuses the picker reads.
- **Out of scope:**
  - Reasoning on Chat Completions (displaying `reasoning_content`, replaying it, sending
    reasoning effort).
  - Non-default gateways (the `cf-aig-gateway-id` header), dynamic routes (`dynamic/<name>`), BYOK
    alias selection, `cf-aig-*` cache/retry/metadata
    headers.
  - Usage and cost reporting.
  - Fetching the catalog from Cloudflare.
  - Chat Completions for the `openai` or `openrouter` profiles.
  - The provider-specific passthrough URL (`gateway.ai.cloudflare.com/.../openai`).

## User Stories

- **US-1 (must).** As a user with a Cloudflare account, I want to reach the OpenRouter-style catalog
  through my AI Gateway with one Cloudflare token.
  - Given `[cloudflare] url = "…/accounts/<id>/ai/v1"` in `miso.toml` and a token in `CLOUDFLARE_API_TOKEN` or
    the auth store, when I pick `cloudflare/moonshotai/kimi-k3` via `/provider` or `/model` (or set
    it as `model` in config), then my next message streams from Cloudflare and the Status Bar shows
    that Model ID.
  - Requests go to the account's `default` gateway.
- **US-2 (must).** Given a Chat Completions model, when it calls a tool, then the call executes and
  its output is sent back on the next call, as on Responses models. The same holds for
  `cloudflare/openai/gpt-6-luna` on Responses.
- **US-3 (must).** Given a Session that used `cloudflare/openai/gpt-6-luna` (Responses, with
  Reasoning Items), when I switch to `cloudflare/moonshotai/kimi-k3` (Chat Completions) and back,
  then each call succeeds, no reasoning is sent to the Chat Completions endpoint, and the history,
  including tool calls, is preserved.
- **US-4 (must).**
  - Given no token or no `url`, then `/provider` marks `cloudflare` with a hint naming what
    is missing: `run miso auth cloudflare or set CLOUDFLARE_API_TOKEN` and/or
    `set [cloudflare] url in miso.toml, then /restart`. When both are missing the hints are
    joined with `; `.
  - Given Cloudflare returns 401, then the error names the token and the required
    Account > Workers AI > Read permission.
- **US-5 (must).** `miso auth cloudflare` prompts for the token (hidden input, rejects empty) and
  stores it `0600`, like OpenRouter; `miso auth logout cloudflare` removes it.
- **US-6 (must).** Each catalog model has a fixed Endpoint: Responses for models in the Endpoint
  Table (initially `openai/gpt-6-luna`, `z-ai/glm-5.3`), Chat Completions otherwise. A model not in
  the catalog (for example set via `MISO_MODEL`) uses Chat Completions.
- **US-7 (must).** Given `finish_reason: "length"`, then the turn ends with the `Length` Stop
  Reason, as on Responses.

## Constraints

- ADR-0008: the UI never imports `crate::provider`; the Agent reaches models only through
  `trait Provider`. The Endpoint choice stays behind that trait.
- ADR-0010: stateless calls. The whole Prompt Projection is sent each call; no server-side state.
- ADR-0003: parse at the boundary (config, credentials, wire chunks), make impossible states
  impossible, test at the edges.
- ADR-0002: the auth store stays `0600`.
- Session format stays `miso-session-v4`; no migration.
- Files stay under 1000 lines; `src/config.rs` is already 891, so new config types go in a
  submodule.

## Context

Cloudflare (docs read 2026-12-10):

- Unified endpoint: `POST https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1/responses`
  and `/ai/v1/chat/completions`. The gateway is chosen by header `cf-aig-gateway-id` (default
  `default`; created on first authenticated request).
- Auth: `Authorization: Bearer <Cloudflare API token>`. The token needs Account > Workers AI > Read;
  a token with only an AI Gateway permission returns 401 (error code 10000).
- Model names: third-party `author/model` (note `xai/`, `alibaba/`, `minimax/m3`), Workers AI
  `@cf/author/model`. Responses support is per model: `openai/gpt-6-luna` and `z-ai/glm-5.3` list
  "Responses, Chat Completions"; `moonshotai/kimi-k3` lists Chat Completions only; `@cf/` models
  are "model dependent".
- SSE framing on the unified endpoint is not documented in detail.

Miso today:

- `OpenRouterProvider` (`src/provider/openrouter.rs`) is a thin wrapper: a `ResponsesBackendPolicy`
  for the shared `ResponsesClient` plus `Authorization` in the reqwest client's default headers.
- `build_request` (`responses_client/request.rs`) maps the five `PromptTurn` variants
  (`User`, `Assistant`, `Reasoning`, `ToolCall`, `ToolOutput`; `src/agent/projection.rs:13-36`)
  plus system context and the runtime checklist (sent as a final user message).
- SSE framing (`SseDecoder`, `src/provider/sse.rs`) and HTTP error mapping
  (`src/provider/http_errors.rs`, helpers take the endpoint name) are shared by both endpoint
  families. Event mapping (`parse_response_event`, `process_sse_messages`) is Responses-specific.
  `ResponsesClient::stream` is shared by OpenRouter and Cloudflare.
- `ProviderEvent` (`src/provider/types.rs:3-35`): `TextDelta`, reasoning events, `ToolCallStarted
  {item_id, call_id, name}`, `ToolCallArgumentsDelta`, `ToolCallArgumentsDone`, `Done {stop_reason}`,
  `Error`. `StopReason`: `EndTurn`, `Length`, `Other`. No usage event.
- Reasoning Items are tagged with a `ProviderKind`; projection replays only items whose tag is
  absent or equals the active kind (`projection.rs:298-303`). The tag cannot distinguish endpoints.
- `ProviderKind` (`config.rs:29-51`), catalog `models_for_provider` (`config.rs:430`).
- `ActiveProvider`, `build_provider`, `ProviderPool` (`src/provider/factory.rs`). `ProviderPool::get`
  used to build from `Config::default()`, so any per-provider config was lost on a lazy switch or
  subagent launch. The daemon seeds one pool (`src/daemon/host.rs`).
- Credentials: `ResolvedAuth`, `resolve_credentials_for_kind` (env first, then store,
  `auth.rs:461`), `credential_status` (pure, per `ProviderKind`, `auth.rs:395`) used by the picker
  through `src/agent/agent_loop/active_choice.rs:70`.
- HTTP tests use wiremock 0.6 (`src/provider/openai/tests.rs:126`); decoder tests feed in-memory
  byte chunks (`openai/tests.rs:28`).

### Research map

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Responses request, decode | `responses_client/` | reuse | Responses-capable Cloudflare models |
| Backend URL | `ResponsesBackendPolicy.responses_url: &'static str` | modify: owned `String` | URL comes from config |
| SSE framing | `SseDecoder` in `responses_client/events.rs` | modify: move to `src/provider/sse.rs`, generic error text | Shared by both endpoint families |
| HTTP error mapping | `responses_client/errors.rs` | modify: move to `src/provider/http_errors.rs`, endpoint-named | Shared by both endpoint families |
| Responses streaming | per-provider loops | modify: `ResponsesClient::stream`, shared by OpenRouter and Cloudflare | Responses-capable Cloudflare models |
| Chat request building | none | new: Chat request builder | Chat-only models (US-1, US-2) |
| Chat stream decoding | none | new: Chat decoder | Chat-only models (US-1, US-2, US-7) |
| Endpoint per model | none | new: Endpoint Table in `CloudflareProvider` | US-6 |
| Auth and gateway headers | reqwest default headers (`openrouter.rs:45`) | reuse | US-1 |
| Provider Profile | `ProviderKind` | modify: add `Cloudflare` | US-1 |
| Catalog | `models_for_provider` | modify: add `cloudflare` arm | US-1 |
| Endpoint base URL | none | new: `CloudflareConfig { url }` | US-1, US-4 |
| Credential | `ResolvedAuth`, `miso auth openrouter` | modify: `CloudflareToken`, `miso auth cloudflare` | US-4, US-5 |
| Building the provider | `build_provider`, `ActiveProvider` | modify: add variant and arm | US-1 |
| Lazy switch, subagents | `ProviderPool::get` from `Config::default()` | modify: capture the startup `Config` | US-1 via `/provider` |
| Picker availability | `credential_status` | modify: `ProviderPool::statuses` adds the url hint; `ProviderSwitch::from_pool` delegates | US-4 |
| Reasoning replay | `ProviderKind` tag filter | reuse: Chat builder drops `Reasoning` turns | US-3 |
| HTTP tests | wiremock, byte-chunk decoder tests | reuse | All |

## Architecture

All changes are in the Provider and Auth layers plus config and CLI. The Agent loop and the UI are
unchanged; the UI sees the new `ProviderKind` only through existing picker data.

### Components

- **Chat ProviderClient** (`src/provider/chat_client/`, new). Endpoint-generic; nothing
  Cloudflare-specific.
  - `request.rs`: pure `build_request(&PromptProjection, &CallSettings) -> ChatRequest`.
    - System context → one `system` message.
    - `User` / `Assistant` → `user` / `assistant` messages.
    - `Reasoning` turns are dropped first.
    - Each `ToolCall` turn → its own `assistant` message with one `tool_calls` entry; an
      immediately preceding `Assistant` turn's text becomes that message's `content`, else it is
      `null`. The projection pairs each call with its output.
    - `ToolOutput` → `{role: "tool", tool_call_id, content}`.
    - The runtime checklist → final `user` message, its text shared with Responses through the
      Prompt Projection.
    - Tool definitions → `{type: "function", function: {name, description, parameters}}`, in
      registration order; `tools` omitted when empty.
    - `stream: true`; reasoning effort is not sent.
  - `events.rs`: a decoder state machine over `chat.completion.chunk` that yields
    `ProviderEvent`s (see API Design). Holds open tool calls (id, optional `index`, accumulated
    arguments).
  - `ChatClient` holds the endpoint URL and a label; `send_request` POSTs with
    `Accept: text/event-stream` and maps failures with the shared HTTP error helpers.
- **Shared streaming pieces** (modify). `SseDecoder` moves to `src/provider/sse.rs` with a generic
  parse error message; `responses_client/errors.rs` moves to `src/provider/http_errors.rs`, whose
  helpers take the endpoint name. `ResponsesClient::stream` is shared by OpenRouter and Cloudflare.
  Neither endpoint family imports the other's internals.
- **`ResponsesBackendPolicy.responses_url`** (modify) becomes an owned `String`.
- **`CloudflareProvider`** (`src/provider/cloudflare.rs`, new).
  - `new(token, &CloudflareConfig)` delegates to a private base-URL constructor that does all
    construction; tests call it with the wiremock URL, so `CloudflareConfig` keeps its https-only
    invariant (decisions.md T9).
  - One reqwest client with default header `Authorization: Bearer <token>` (sensitive).
  - A `ResponsesClient` at `{url}/responses`
    (`auto_reasoning_continuity: false`, passthrough model, no default instructions) and a
    `ChatClient` at `{url}/chat/completions`.
  - Endpoint Table: `const RESPONSES_MODELS: &[&str] = &["openai/gpt-6-luna", "z-ai/glm-5.3"]`;
    every other model uses Chat Completions. `stream` picks the client from `settings.model`.
  - Maps an `Api` error with status 401 to one whose message adds the token and
    Account > Workers AI > Read hint.
- **Config** (`src/config/cloudflare.rs`, new). `CloudflareConfig { url: Url }`, parsed once from
  `[cloudflare] url`: an absolute `https` URL; a trailing `/` is trimmed. Carried as
  `Config.cloudflare: Option<CloudflareConfig>`.
- **`ProviderKind::Cloudflare`** (modify `config.rs`): `as_str`/`parse`/`ALL` arms and a catalog
  arm in `models_for_provider`.
- **Auth** (modify `auth.rs`, `cli.rs`, `main.rs`). `ResolvedAuth::CloudflareToken { token }`;
  resolution reads `CLOUDFLARE_API_TOKEN`, else the store key `cloudflare`; `credential_status`
  gains the matching arm. `miso auth cloudflare` and `miso auth logout cloudflare`.
- **Factory** (modify `factory.rs`).
  - `ActiveProvider::Cloudflare`, its `build_provider` arm (missing `config.cloudflare` →
    `ProviderError::Configuration`), and its `stream` arm.
  - `ProviderPool` captures the startup `Config` and builds from it instead of `Config::default()`,
    so lazy switches and subagents see `[cloudflare]`; changes need `/restart`. It also owns the
    provider statuses.
- **Picker availability** (`factory.rs`). `ProviderPool::statuses` marks `cloudflare` Available only
  when its credential resolves and `config.cloudflare` is present. A missing url reads
  `set [cloudflare] url in miso.toml, then /restart`, appended with `; ` after the token hint when
  both are missing. `ProviderSwitch::from_pool` (`active_choice.rs`) delegates to the pool.
- **Protocol version** (`src/protocol.rs`). `ProviderKind::Cloudflare` is a new wire variant, but
  `MIN_SUPPORTED` stays `0.1.0`: no release has shipped, so no older peer exists (decisions.md
  T11). Before merge, check `git ls-remote --tags origin`; if a release tag exists, raise it.

### Where untrusted input is parsed

- `[cloudflare]` → `CloudflareConfig` at config load.
- Token → `SecretValue` at credential resolution.
- Wire chunks → `ProviderEvent` in the Chat decoder (and the existing Responses decoder).

### Test seams

- Chat request builder: Prompt Projection in, JSON out (one assistant message per tool call,
  reasoning dropped, checklist last, tools omitted when empty).
- Chat decoder: byte chunks in, `ProviderEvent`s out (text, interleaved tool calls, finish reasons,
  `[DONE]`, error chunk, premature end, missing first `id`).
- `CloudflareProvider` over wiremock: the configured URL, the `Authorization` header, Responses vs Chat dispatch
  per model, the 401 hint.
- Config parsing (`[cloudflare]` valid, missing, invalid IDs, default gateway).
- Auth resolution (env precedence, store, missing) and `miso auth cloudflare` storing `0600`.
- `ProviderPool` builds `cloudflare` from the startup config; picker status for missing token,
  missing `url` and both.

### Existing modules this design grows

| Module | Gains |
|---|---|
| `src/config.rs` (891 lines) | `ProviderKind::Cloudflare` arms, catalog arm, `cloudflare` field; types in `config/cloudflare.rs` |
| `src/auth.rs` (619 lines) | one `ResolvedAuth` variant, env constant, resolve and status arms |
| `src/provider/factory.rs` | one variant, two match arms; pool config and statuses |
| `src/provider/responses_client` | owned URL; loses SSE framing and error helpers to shared modules |
| `src/cli.rs`, `src/main.rs` | the `auth cloudflare` subcommand |
| `src/agent/agent_loop/active_choice.rs` | `ProviderSwitch::from_pool` delegates statuses to the pool |

### Glossary

Add to `src/provider/CONTEXT.md` during implementation; extend **Provider Profile** with
`cloudflare`.

- **Chat Completions Endpoint**: the `chat/completions` API family used for model interaction.
- **Chat ProviderClient**: the internal client that sends Prompt Projection to a Backend's Chat
  Completions Endpoint and normalizes the stream into `ProviderEvent`s.
- **Endpoint Table**: the per-model choice of Endpoint within one Provider Profile.

## API Design

### Configuration and CLI

```toml
model = "cloudflare/moonshotai/kimi-k3"

[cloudflare]
url = "https://api.cloudflare.com/client/v4/accounts/<account_id>/ai/v1"
```

- `CLOUDFLARE_API_TOKEN` takes precedence over the stored token.
- `miso auth cloudflare`: hidden prompt, rejects empty. `miso auth logout cloudflare`: removes it.

### Outbound HTTP

- `POST {url}/responses` or `{url}/chat/completions`.
- Headers: `Authorization: Bearer <token>` (sensitive),
  `Accept: text/event-stream`.
- Responses body: unchanged from today's `build_request`.
- Chat Completions body:

```json
{
  "model": "moonshotai/kimi-k3",
  "stream": true,
  "messages": [
    {"role": "system", "content": "<system context>"},
    {"role": "user", "content": "…"},
    {"role": "assistant", "content": "…",
     "tool_calls": [{"id": "call_1", "type": "function",
                     "function": {"name": "read", "arguments": "{…}"}}]},
    {"role": "tool", "tool_call_id": "call_1", "content": "…"},
    {"role": "user", "content": "<runtime checklist>"}
  ],
  "tools": [{"type": "function",
             "function": {"name": "…", "description": "…", "parameters": {}}}]
}
```

An assistant message with only tool calls has `"content": null`.

### Inbound stream (Chat Completions)

- SSE `data:` lines carrying `chat.completion.chunk` JSON, ending with `data: [DONE]`.
- Read `choices[0].delta.content`, `choices[0].delta.tool_calls[].{index, id, function.name,
  function.arguments}` and `choices[0].finish_reason`; ignore everything else, including
  `reasoning_content` and `usage`.
- Mapping:
  - non-empty `delta.content` → `TextDelta`.
  - a fragment resolves to an open call by `index`, or by `id` when `index` is missing or the `id`
    differs from the call at that index (a new call); with neither, it continues the last call.
  - a fragment that opens a new call → `ToolCallStarted { item_id: <id>, call_id: <id>, name }`
    (`item_id = call_id`, as the Agent loop rejects repeated item ids); without `id` or `name` →
    `Error(Parse)`.
  - non-empty `function.arguments` fragments → `ToolCallArgumentsDelta { item_id, delta }`.
  - a non-empty `finish_reason` → `ToolCallArgumentsDone { item_id, arguments }` for each open
    call in opening order (empty arguments close as `"{}"`), then `Done { stop_reason }`:
    `stop`/`tool_calls` → `EndTurn`, anything else → `Other`. `length` → `Done(Length)` only,
    leaving open calls to the Agent loop's incomplete-call handling. An empty `finish_reason` is
    not terminal.
  - a chunk with a top-level `error` object → `Error(Api)`.
  - `[DONE]` without a `finish_reason` → `Done(EndTurn)`, as on Responses; stream end with
    neither → `Error`.

### Errors

- Non-2xx → shared `non_success_error` → `Api { status, code }`. On `cloudflare`, a 401 message adds:
  "check CLOUDFLARE_API_TOKEN / miso auth cloudflare; the token needs Account > Workers AI > Read".
- Missing `[cloudflare]` when building → `Configuration("set [cloudflare] url in miso.toml")`.
- Missing token → `Credential("run miso auth cloudflare or set CLOUDFLARE_API_TOKEN")`.

### Catalog

`models_for_provider("cloudflare")`, in this order (OpenRouter list translated; names not on
Cloudflare dropped):

```
moonshotai/kimi-k3.1-pro
moonshotai/kimi-k3
anthropic/claude-opus-5.5
anthropic/claude-sonnet-5.5
anthropic/claude-fable-5.1
anthropic/claude-haiku-5.5
openai/gpt-6-luna
google/gemini-4-argon
xai/grok-4.7
z-ai/glm-5.3
@cf/zai-org/glm-5.3-flash
xiaomi/mimo-v2.6-pro
@cf/qwen/qwen3.8-27b
@cf/deepseek-ai/deepseek-v4-pro-0813
deepseek-ai/deepseek-v4.1-flash-1017
minimax/m3
minimax/m3.1-flash
```

Dropped (not listed by Cloudflare): `z-ai/glm-5.3-prime`, `xiaomi/mimo-v2.6-pro-ultraspeed`,
`xiaomi/mimo-v2.6-flash`, `qwen/qwen3.8-max-prime`, `qwen/qwen3.8-2.4t-a95b`, `qwen/qwen3.8-flash`,
`mistralai/mistral-large-4-0`, `mistralai/devstral-2512`.

Every entry is smoke-tested live before release (one text turn, one tool call); failures are
removed, and models that succeed on Responses are added to the Endpoint Table.

## Data Model

- Auth store: new key `cloudflare` with the existing `AuthRecord::ApiKey { key }` shape, `0600`.
  No schema change.
- Session format: unchanged (`miso-session-v4`). Model IDs like `cloudflare/@cf/qwen/qwen3.8-27b`
  are valid today. Chat Completions writes no Reasoning Items; Responses Reasoning Items keep the
  `cloudflare` tag.
- No migrations.

## Trade-offs

- **Responses-only Cloudflare profile** — smallest change, but most of the catalog (Kimi included)
  would be unreachable. Rejected: the goal is OpenRouter's reach.
- **Chat Completions for all Cloudflare models** — one code path, but loses reasoning continuity
  for Responses-capable models. Rejected in favour of the Endpoint Table.
- **Endpoint carried in `ModelId` or `CallSettings`** — ripples into the pool key, Session format
  and pickers. Rejected: the Endpoint stays hidden behind `trait Provider`.
- **Account ID in the auth store** — it is not a secret; kept in `miso.toml`.
- **Separate `account_id` / `gateway_id` keys** — Cloudflare-specific config and URL building;
  one `url` is simpler and pasteable. Gateways other than `default` are out of scope.
- **Provider-specific passthrough URL** — reaches only one vendor; the unified endpoint is the
  OpenRouter equivalent.

Known limitations:

- Chat Completions models show no reasoning, replay none, and receive no reasoning effort.
- The Endpoint Table and catalog are static and will go stale.
- `url` changes take effect after `/restart` (the pool captures the startup config and caches
  providers), as credential changes do today.
- No usage or cost reporting; no dynamic routes, BYOK aliases or `cf-aig-*` cache headers.
- Cloudflare models have no price or context-window data (`model_catalog` returns `None`).
- Several catalog names come from Cloudflare catalog cards rather than model pages.

## Open Questions

Decisions taken during implementation are in [decisions.md](decisions.md). Still open, resolved by
the live smoke test (T14), not by design:

1. Which catalog models work over the unified endpoint with text and tool calls; which also work
   over Responses (add to the Endpoint Table).
2. Whether Cloudflare's Chat Completions stream sends `[DONE]`, and whether tool-call `id` and
   `name` arrive only in the first fragment. The decoder handles both forms of termination and
   resolves fragments by index or id.

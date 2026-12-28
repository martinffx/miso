# Configured Provider Profiles

## Problem

- There are countless inference providers and gateways, and Miso cannot ship a hand-written
  profile for each one.
- All of them speak one of four wire formats: Anthropic Messages, Decisions, OpenAI Chat
  Completions and OpenAI Responses.
- Miso implements each format once and treats a provider as configuration: a URL, an Endpoint
  and the mappings and overrides for that Endpoint.
- Today a provider is a variant of a closed enum. The `cloudflare` branch added one provider
  with about 1,500 lines: an enum variant, a protocol change, an auth command and a
  hand-written model list that goes stale.

## Scope

**In scope**

- Providers defined in `miso.toml`, each with a name, a URL, one Endpoint, a credential, a
  models.dev mapping, extra models, request headers, request body fields and three switches.
- Two Endpoints for configured profiles: Responses and Chat Completions.
- Token usage and estimated cost on Chat Completions, and reasoning shown on Chat Completions.
- URL overrides for the built-in profiles `openrouter` and `openai`.
- A provider's name is open: it is stored in sessions and crosses the daemon protocol as a
  plain name.
- The hard-coded `cloudflare` profile is removed.

**Out of scope**

- Anthropic Messages and Decisions for configured profiles. They are later items in the
  stack and each gets its own design.
- Stored credentials for configured profiles (`miso auth <name>`).
- Login commands and request signing. They return with Vertex AI, Bedrock and Azure OpenAI.
- Reading the model list from the gateway.
- Replaying reasoning on Chat Completions, and sending reasoning effort on it.
- Overrides and switches per model.

## User Stories

**US-1 (must). Use a provider defined in config.**
- Given a provider entry with a name, URL, Endpoint and credential variable that is set, when
  the user picks one of its models with `/model` or sets `model` in config, then the next
  message is served by that provider and the Status Bar shows that Model ID.

**US-2 (must). List its models from the models.dev cache.**
- Given the entry names models.dev providers, when `/model` is opened for that provider, then
  every model of those providers is listed, plus the entry's extra models.
- A model in neither list can still be used by typing its full Model ID.
- Price and context limits come from models.dev.
- A models.dev provider or model the cache lacks logs a warning. The model works without
  price or limits.

**US-3 (must). Tool calls on a Chat Completions provider.**
- Given a provider whose Endpoint is Chat Completions, when the model calls a tool, then the
  call runs and its output goes back on the next call.

**US-4 (must). Usage and cost on a Chat Completions provider.**
- Given such a provider, when a call ends, then token usage is recorded.
- The Status Bar shows an estimated cost when models.dev has a price, and marks the cost as
  incomplete when it has none.

**US-5 (must). Credential.**
- Given the provider's environment variable is unset, then `/provider` shows the provider as
  unavailable, with a hint naming the variable.
- Given it is set, every request carries the token in the header named in config, by default
  `Authorization: Bearer <token>`.
- The token never appears in logs.

**US-6 (must). Bad configuration fails at load.**
- Config load names the faulty key when an entry has:
  - a name that is empty, contains `/`, or is `openai`, `openrouter` or one of their legacy
    spellings;
  - a URL that is not `https`, or that carries a query, a fragment, a username or a password;
  - an unknown Endpoint;
  - a switch that does not apply to its Endpoint;
  - a body field that Miso itself sets.

**US-7 (must). Sessions stay readable.**
- Given a session that used a provider which has since been removed from config, when the
  session is opened, then it loads with a warning and runs on the default model.
- Its reasoning items are kept and not replayed.

**US-8 (must). Override a built-in provider's URL.**
- Given `[openrouter] url`, or `[openai] url` with an API key, when Miso starts, then model
  calls go to that URL and a warning is logged once.
- Given `openai` with an OAuth login and an override, then building the provider fails with an
  error that names `[openai] url`.

**US-9 (should). Headers and switches.**
- Given a provider with an extra header, every request carries it.
- Given a header value containing `{session_id}`, each request carries that session's ID.
- Given `reasoning_field` is set, only that field's text is read as reasoning.
- Given it is not set, text in `reasoning` or `reasoning_content` is read as reasoning.
- Given `stream_usage` is off, Miso does not ask for usage in the stream.

**US-10 (should). Switch Endpoint mid-session.**
- Given a session on a Responses provider, when the user switches to a Chat Completions
  provider, then the next call succeeds, no reasoning is sent to it, and the history,
  including tool calls, is preserved.

**US-11 (should). Pickers list every provider.**
- `/provider` and `/config` show configured providers next to `openai` and `openrouter`,
  each with its credential status.

**US-12 (should). Extra body fields.**
- Given a provider with extra body fields, every request body carries them.
- A field Miso itself sets is rejected when config loads.

## Constraints

- ADR-0003: parse, don't validate. Config, the models.dev document, wire chunks and stored
  session lines become typed values once, at the edge.
- ADR-0003: make impossible states impossible. A switch that applies only to Chat Completions
  cannot be set on a Responses provider.
- ADR-0008: the UI never imports providers. The model picker gets model names without reading
  the catalog module, which imports provider types.
- ADR-0010: stateless calls. The whole Prompt Projection is sent on every call.
- ADR-0002: the auth store is unchanged.
- The session format stays `miso-session-v4`.
- Files stay under 1000 lines. `src/config.rs` is about 890 lines, so the provider table goes
  in a new file.
- A new variant in Session data raises `MIN_SUPPORTED` (agent-daemon decision T33). No
  release has shipped, so it stays `0.1.0`; check the release tags before merge.

## Context

### Miso today

- `ProviderKind` is a closed, `Copy` enum (`src/config.rs:36-73`). About 36 files use it, most
  only to pass a provider around. Five places depend on which variant it is: building the
  provider, resolving credentials, looking up models.dev data, listing models and labelling
  the picker.
- `ModelId` is `<provider>/<model>`, parsed by `FromStr` (`src/config.rs:170-186`). In
  `RawConfig`, `provider` is typed during deserialization (`:379`) and `model` is parsed in
  `TryFrom`, after the whole raw table exists (`:406-436`).
- `/model` lists the models of a static function, `models_for_provider`
  (`src/config.rs:501-543`), and computes the list each time the picker opens
  (`src/ui/realm/slash/catalog.rs:54-68`). The UI never holds the model catalog.
- `Catalog::parse` keeps only the `openai` and `openrouter` sections of the models.dev
  document (`src/model_catalog.rs:56-90`). The `ModelCatalog` handle publishes a new catalog
  to its clones (`:133-165`). Only the Agent loop reads it, to price a call.
- A call is priced billed, else estimated from models.dev, else unknown
  (`src/agent/agent_loop/provider_call.rs:503-519`).
- `trait Provider` requires `stream`; `decide` defaults to an error
  (`src/provider/trait_def.rs:18-55`). Auto-approval resolves the decision model's provider
  by enum name (`src/agent/agent_loop/review_outcomes.rs:126-151`).
- The branch `feat/provider-cf-ai-gateway` added a Chat Completions client
  (`src/provider/chat_client/`). Its request body is exactly `model`, `stream`, `messages`
  and `tools` (`request.rs:130-146`). Its decoder ignores `usage` and reasoning
  (`events.rs:12-28`). Only the Responses decoder emits usage events
  (`responses_client/events.rs:549-555`).
- `ResponsesBackendPolicy` holds `&'static str` labels and the Responses URL
  (`src/provider/responses_client.rs:43-51`). Extra headers are merged in `send_request`
  (`responses_client/request.rs:280-282`).
- `OpenRouterProvider` has two independent address constants (`src/provider/openrouter.rs:23-24`).
  Decisions and the model lookup use the second.
- `OpenAiProvider` picks its URL per backend (`src/provider/openai.rs:393-414`). OAuth uses
  the ChatGPT Codex backend.
- A reasoning item stores its provider as a `ProviderKind`
  (`src/agent/types/assistant_turn.rs:287-289`). A line that fails to parse makes a session
  log corrupt (`src/session_store/log.rs:114-119`). A stored root model that cannot be read
  loads as none, with a warning (`src/agent/types/delegation.rs:109-120`).
- Provider names cross the daemon protocol as strings (`src/agent/protocol.rs:176-216`,
  `src/protocol/message.rs:185-237`). Two readers call `ProviderKind::parse`, so an unknown
  name is an error there today.

### Reference

OpenCode's provider configuration has the three mechanisms this design adopts: extra headers,
extra body fields and named compatibility switches, all set on a provider
(opencode.ai/docs/providers, opencode.ai/docs/models, read 2026-12-17).

### Named providers

These providers must be reachable through configuration alone. Facts come from each
provider's documentation, read on 2026-12-17.

| Provider | Base URL | Formats | Credential | Quirks |
|---|---|---|---|---|
| Cloudflare AI Gateway | `https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1` | Chat Completions, Responses, Anthropic Messages | Bearer token | `cf-aig-gateway-id` required for Workers AI models; unknown fields rejected; stream usage request not documented |
| Modal | Endpoint host plus `/v1` | Chat Completions, Responses, Anthropic Messages | Bearer token, or two named headers | Usage sent without a request |
| Fireworks | `https://api.fireworks.ai/inference/v1` | Chat Completions, Responses, Anthropic Messages | Bearer token | Usage sent without a request; unknown fields rejected |
| Together | `https://api.together.ai/v1` | Chat Completions, Responses, Anthropic Messages | Bearer token | Reasoning in `reasoning` or `reasoning_content`, by model; stream usage request not documented |
| Groq | `https://api.groq.com/openai/v1` | Chat Completions, Responses (beta, stateless) | Bearer token | `max_completion_tokens`; usage on request; reasoning needs `reasoning_format` or `include_reasoning` in the body; `n` must be 1 |
| DeepInfra | `https://api.deepinfra.com/v1/openai` | Chat Completions, Responses, Anthropic Messages | Bearer token | `max_tokens`; usage on request |
| Cerebras | `https://api.cerebras.ai/v1` | Chat Completions | Bearer token | Reasoning needs `reasoning_format` in the body; `n` must be 1 |
| Nebius Token Factory | `https://api.tokenfactory.nebius.com/v1` | Chat Completions, Responses | Bearer token | Usage only on request |
| Baseten | `https://inference.baseten.co/v1` | Chat Completions, Responses, Anthropic Messages | Bearer token | Usage only on request; unknown fields rejected |
| OpenCode Go | `https://opencode.ai/inference/go/openai/v1` | OpenAI-compatible | Bearer token | Requires a session ID in `x-opencode-session` |
| OpenCode Zen | `https://opencode.ai/zen/v1` | Responses, and a decisions endpoint | Bearer token | Its decisions endpoint differs from OpenRouter's |

Sources: developers.cloudflare.com/ai-gateway/usage/rest-api,
modal.com/docs/guide/endpoints, docs.fireworks.ai/tools-sdks/openai-compatibility,
docs.together.ai/docs/inference/openai-compatibility, console.groq.com/docs/api-reference,
docs.deepinfra.com/chat/overview, inference-docs.cerebras.ai/resources/openai,
docs.tokenfactory.nebius.com/api-reference/introduction,
docs.baseten.co/reference/inference-api/overview, opencode.ai/docs/console/go,
open-code.ai/en/docs/zen.

models.dev names, from the local cache:

| Provider | models.dev provider |
|---|---|
| Groq, DeepInfra, Cerebras, Nebius, Baseten, Modal | Same name |
| Fireworks | `fireworks-ai` |
| Together | `togetherai` |
| Cloudflare AI Gateway | `cloudflare-ai-gateway`, `cloudflare-workers-ai` |
| OpenCode Go | `opencode-go` |

Every snippet was checked against the provider's documentation. The Cloudflare live check is still pending.

### Relation to the branch

- Keep the generic work on `feat/provider-cf-ai-gateway`: shared SSE framing and HTTP errors,
  the Responses client with an owned URL, the Chat Completions client, and the provider pool
  built from the config, and replaced on `/reload`.
- Remove the Cloudflare-specific work: `[cloudflare]`, `ProviderKind::Cloudflare`,
  `CloudflareProvider`, its endpoint table and catalog, and `miso auth cloudflare`. None of
  it has shipped.
- This spec supersedes `docs/specs/2026-12-10-provider-cloudflare`.

### Research map

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Provider identity | `ProviderKind`, `src/config.rs:36-73` | delete: replaced by an open name | Any provider is defined in config |
| Provider name type | none | new: `ProviderId` in `src/config/providers.rs` | US-1, US-7 |
| Provider table and parsing | none | new: `ProviderTable` in `src/config/providers.rs` | US-1, US-6 |
| Model ID parsing | `ModelId` `FromStr`, `src/config.rs:170-186` | modify: the first segment is a provider name | US-1 |
| Config load | `RawConfig`, `src/config.rs:372-436` | modify: `provider` is a string; the table is read before `model` | US-1, US-6 |
| Static model lists | `models_for_provider`, `src/config.rs:501-543` | delete: replaced by the models.dev mapping | US-2 |
| Model names for the picker | none | new: names per models.dev provider, read at startup | US-2, ADR-0008 |
| Default model | `default_model_for`, `src/config/settings.rs:208` | modify: works for any provider | US-1 |
| Provider seam | `trait Provider`, `src/provider/trait_def.rs:18-55` | reuse | US-3 |
| Building a provider | `build_provider`, `src/provider/factory.rs:174-217` | modify: builds any provider from its definition; applies URL overrides | US-1, US-8 |
| Provider pool | `ProviderPool`, `src/provider/factory.rs:41-171` | modify: keyed by provider name | US-1, US-10 |
| Responses policy | `ResponsesBackendPolicy`, `src/provider/responses_client.rs:43-51` | modify: owned labels, URL and overrides from the definition | US-1 |
| Request headers | `send_request`, `responses_client/request.rs:280-282` | modify: extra headers, with `{session_id}` | US-9 |
| Request body fields | typed `ResponsesRequest`; `ChatRequest` | modify: extra fields merged last | US-12 |
| Chat usage | ignored, `chat_client/events.rs:146-148` | modify: requested and decoded | US-4 |
| Chat reasoning | ignored, `chat_client/events.rs:24-28` | modify: read from the reasoning field | US-9 |
| Token-limit field | none sent; `CallSettings`, `src/agent/types/settings.rs:7-10` | new: the key is parsed and unused | US-9 |
| Cost of a call | `call_usage`, `provider_call.rs:503-519` | reuse | US-4 |
| Catalog parse | `Catalog::parse`, `src/model_catalog.rs:70-80` | modify: keeps every models.dev provider | US-2 |
| Catalog handle | `ModelCatalog`, `src/model_catalog.rs:133-165` | reuse | US-2 |
| Credentials | `ResolvedAuth`, `src/auth.rs:328-333,451-525` | modify: one kind for configured profiles | US-5 |
| Status hints | `credential_status`, `src/auth.rs:428-438`; `ProviderPool::statuses` | modify: the hint names the variable | US-5 |
| Cloudflare auth commands | `src/cli.rs:113-174`, `src/main.rs:251-305` | delete | Replaced by config |
| Reasoning tag | `ReasoningItem.provider`, `assistant_turn.rs:287-289` | modify: an open name | US-7 |
| Protocol carriers | `src/agent/protocol.rs:176-216`, `src/protocol/message.rs:185-237` | modify: accept any name | US-1, US-11 |
| OpenRouter addresses | `src/provider/openrouter.rs:23-24` | modify: the Responses base comes from config | US-8 |
| OpenAI address | `responses_policy`, `src/provider/openai.rs:393-414` | modify: the API-key URL comes from config | US-8 |
| Auto-approval resolution | `review_outcomes.rs:126-151` | modify: resolves by provider name | US-1 |

## Architecture

### Domain model

- **Provider Profile** (existing term, amended): a named Provider selection. Any name is a
  Provider Profile. `openai` and `openrouter` are built-in profiles whose definitions are
  written in code; every other profile is defined in `miso.toml`.
- **Provider Definition** (new term): the URL, Endpoint, credential, models.dev mapping,
  extra models and request overrides of a Provider Profile. A built-in profile's definition
  also names the behaviour config cannot express: OAuth login, billed-cost reporting and
  Decisions.
- The other terms keep their meaning: Backend, Endpoint, ProviderClient, Responses
  ProviderClient, Chat ProviderClient, Model ID.

### The provider table

- `src/config/providers.rs` (new) holds `ProviderId`, `ProviderDefinition` and
  `ProviderTable`, and parses them.
- The table is built once when config loads. It contains the built-in profiles, with any URL
  override applied, and every configured profile.
- `ModelId` holds a `ProviderId`. Any non-empty name without `/` is a valid `ProviderId`, so
  a stored session always parses.
- A stored Model ID whose provider is not in the table is treated like a model that cannot be
  read. The session opens on the default model, with a warning, as it does today
  (`src/agent/types/delegation.rs:109-120`). Reasoning items tagged with that provider are
  kept. Projection replays an item only when its tag is the active provider
  (`src/agent/projection.rs:318-329`), so they are never replayed.
- That check runs only in the daemon's session opening, before the provider lookup
  (`src/daemon/sessions.rs`). The client takes the stored model the daemon resolved
  (`src/app/remote.rs`). The default it falls back to respects environment locks.

### Building a provider

- One new function in `src/provider/factory.rs` builds a provider from a definition: it picks
  the ProviderClient for the Endpoint and applies the credential and the overrides.
- Both clients take the definition's URL and overrides. A small overrides type holds the
  extra headers, the extra body fields and the switches.

### Model lists

- The app reads the models.dev cache file at startup and on `/reload` and keeps the model names of each
  models.dev provider. No provider types are involved, so the UI may use them.
- The picker asks for the names of the profile's mapping, then the profile's extra models, each
  group alphabetically by model name. It calls the same function it calls today.
- Built-in profiles list every models.dev model the same way. Each keeps the default model it
  has today, as one constant in its definition: `openai/gpt-6.2-sol` and
  `openrouter/deepseek/deepseek-v4.1-flash-1017`. A configured profile's default is its first model
  alphabetically, or the configured default when the list is empty.
- The Agent's catalog keeps every models.dev provider and prices a call from the models.dev
  provider the profile maps to. When a model is in more than one of them, the first in the
  mapping wins.
- When `models_dev` is not set and models.dev has no provider of the entry's name, a warning
  is logged and the profile lists only its extra models.

### Where logic and I/O live

- Pure: parsing the provider table, parsing Model IDs, building requests, merging overrides,
  decoding streams, and computing a profile's model names.
- I/O: reading the config file and environment variables, HTTP calls, reading and refreshing
  the models.dev cache, and the two warnings.

### Where untrusted input is parsed

| Input | Becomes |
|---|---|
| `miso.toml`, including `[providers.*]`, `[openrouter]` and `[openai]` | a `ProviderTable`, or a config error naming the key |
| The credential environment variable | a secret value |
| The models.dev document | the catalog, and the model names |
| Wire chunks | `ProviderEvent`s |
| Stored session lines and daemon messages | open provider names |

### Existing modules this design grows

| Module | Change |
|---|---|
| `src/config/providers.rs` (new) | The provider name, the definition and the table |
| `src/config.rs` | Loses `ProviderKind` and the static lists; gains one field |
| `src/provider/factory.rs` | One function that builds a provider from a definition |
| `src/provider/responses_client/` | Takes URL, labels and overrides from the definition |
| `src/provider/chat_client/` | Usage, the reasoning field and overrides |
| `src/auth.rs` | One credential kind for configured profiles |
| `src/model_catalog.rs` | Keeps every models.dev provider; resolves a profile's mapping |
| `src/ui/realm/slash/catalog.rs` and the picker | Lists come from the model names |
| `src/session_store/log.rs`, `src/agent/types/assistant_turn.rs` | An open provider name as the reasoning tag |
| `src/agent/protocol.rs`, `src/protocol/message.rs` | Accept any provider name |
| `src/cli.rs`, `src/main.rs` | The Cloudflare auth commands are removed |

### Test seams

- **Provider table:** TOML in, table or named error out (US-6).
- **Provider from a definition:** over a mock HTTP server. It checks the URL, the credential
  header, extra headers including the session header, body fields, usage and the reasoning
  field (US-1, US-3, US-4, US-5, US-9, US-12).
- **Stream decoders:** bytes in, events out.
- **Model names:** models.dev JSON in, names per mapping out (US-2).
- **Session store:** a log written with a provider absent from the table still loads (US-7).
- **Built-in URL overrides:** a mock server for each built-in, the OAuth error, and the
  startup warning captured from the log (US-8).

## API Design

### Configuration

```toml
[providers.cf]
url = "https://api.cloudflare.com/client/v4/accounts/<account_id>/ai/v1"
endpoint = "chat_completions"
credential = "CLOUDFLARE_API_TOKEN"
models_dev = ["cloudflare-ai-gateway", "cloudflare-workers-ai"]
models = ["extra/model"]
headers = { "cf-aig-gateway-id" = "my-gateway" }
body = { reasoning_format = "parsed" }
reasoning_field = "reasoning_content"
token_limit_field = "max_tokens"
stream_usage = true

[openrouter]
url = "https://my-proxy.example/api/v1"

[openai]
url = "https://my-proxy.example/v1"
```

| Key | Meaning | Default |
|---|---|---|
| `url` | The provider's base address. Miso appends the Endpoint path. | Required |
| `endpoint` | `responses` or `chat_completions` | Required |
| `credential` | The environment variable that holds the token | Required |
| `credential_header` | Sends the raw token in this header instead of `Authorization: Bearer <token>` | Bearer |
| `models_dev` | The models.dev providers the entry maps to | The entry's own name |
| `models` | Models beyond the models.dev mapping | None |
| `headers` | Extra request headers. `{session_id}` in a value is replaced with the session's ID. | None |
| `body` | Extra request-body fields, merged last | None |
| `reasoning_field` | The response field that carries reasoning | Both `reasoning` and `reasoning_content` |
| `token_limit_field` | The request field that would carry an output-token limit | None |
| `stream_usage` | Whether to ask for token usage in the stream | On |

Rules applied when config loads:

- The table name is the provider's name. It must be non-empty, contain no `/`, and must not be
  `openai`, `openrouter`, `openai_oauth` or `openai_api_key`.
- `url` is an absolute `https` URL. A trailing `/` is trimmed. A query, a fragment, a
  username or a password is rejected, because each would change where the request goes or
  which credential is sent.
- `reasoning_field`, `token_limit_field` and `stream_usage` are rejected on a `responses`
  provider.
- A `body` field that Miso sets is rejected. For Chat Completions these are `model`,
  `messages`, `stream`, `tools` and `stream_options`. For Responses they are the fields of
  `ResponsesRequest`.
- On a Responses provider, `previous_response_id` and `conversation` are rejected as extra body
  fields. They would rely on server-held conversation state, which ADR-0010 forbids.
- `token_limit_field` is parsed and stored. Miso sends no output-token limit today, so the
  key has no effect until one exists.

### Outbound HTTP

- `POST {url}/responses` or `POST {url}/chat/completions`.
- Clients for configured profiles and for URL overrides do not follow redirects. A redirect is
  reported as an API error, because a redirect could otherwise carry a custom credential header
  to another server.
- Headers: the credential, `Accept: text/event-stream`, then the extra headers, with
  `{session_id}` replaced.
- The Responses body is unchanged.
- The Chat Completions body is the branch's body, plus `stream_options` with
  `include_usage` when `stream_usage` is on, plus the extra body fields.

### Built-in URL overrides

- `[openrouter] url` and `[openai] url` replace the base address used for model calls. Miso
  appends the same Endpoint path as for a configured provider.
- OpenRouter's Decisions calls and its model lookup keep OpenRouter's own addresses. They
  exist only on OpenRouter's host.
- `openai` with an OAuth login and an override fails when the provider is built:
  `[openai] url applies only to the API key credential; remove the override or log out of
  OpenAI OAuth`. The OAuth backend is never redirected.
- One warning is logged for each override when it starts or changes (startup, `/reload`). It names the profile and the URL, and
  says that model calls and the credential go there.

### Chat Completions stream

- The last chunk that carries a complete `usage` becomes one usage event, sent just before the
  terminal event. Some providers send a running total with every chunk (owner decision, miso-ddca.16).
  Miso reads `prompt_tokens`, `completion_tokens` and `prompt_tokens_details.cached_tokens`.
  OpenAI sends usage in a final chunk with empty `choices`; a provider may send it in a chunk
  that also ends the message, so Miso does not require empty `choices`.
- Text in the reasoning field becomes reasoning summary events, so the interface shows it where
  Responses reasoning appears. A reasoning item is saved, as for Responses summaries. Nothing is
  replayed, because the Chat Completions request drops reasoning turns.

### Errors and warnings

| Case | Result |
|---|---|
| Invalid provider entry | Config load fails with the key and the reason, for example `providers.cf.endpoint: expected "responses" or "chat_completions"` |
| Credential variable unset | The provider is unavailable in `/provider`, with a hint that names the variable |
| Credential variable unset when a call starts | The call fails with an error that names the variable |
| models.dev provider or model missing | A warning is logged; the model works without price or limits |
| `openai` OAuth with a URL override | Building the provider fails with the error above |
| URL override set | One warning when it starts or changes |

## Data Model

- **Config:** the new `[providers.<name>]` tables and the optional `[openrouter]` and
  `[openai]` tables.
- **Sessions:** no format change. Model IDs and reasoning tags store the provider's name, and
  any name is accepted when a session is read.
- **Auth store:** unchanged. Configured profiles do not use it.
- **models.dev cache:** unchanged. Miso reads the model names from it at startup and on `/reload`.
- **Daemon protocol:** no new messages. Provider names are already strings in every message
  that carries one.

## Delivery as a stack

The work lands as a series of stacked commits.

1. Configured profiles with Responses and Chat Completions, including usage and cost. This
   spec.
2. URL overrides for `openrouter` and `openai`. This spec.
3. Headers, body fields and switches. This spec.
4. Anthropic Messages. Its own design. It also turns the reasoning item, defined today as an
   OpenAI Responses item, into an Endpoint-neutral one.
5. Decisions. Its own design. OpenRouter's and OpenCode Zen's decisions endpoints have
   different shapes, so this item decides whether Decisions is one Endpoint or two.

## Trade-offs

- **Closed enum plus one open variant** was rejected. Built-in and configured providers would
  stay two kinds of thing, and the change would grow `src/config.rs`.
- **A global name table** was rejected. It adds global state that must follow config
  re-saves, and tests that run in parallel would share it.
- **URL overrides for built-in profiles** are kept by decision. They reopen the custom-endpoint
  decision of June 2026. An OAuth login with an override is caught only when the provider is
  built. A warning is the only notice that the credential now goes elsewhere. A configured
  profile with the `openrouter` or `openai` models.dev mapping reaches the same proxy without
  these costs.
- **Three switches** are kept by decision. `token_limit_field` is parsed and unused until Miso
  has an output-token limit. No known provider needs `stream_usage` off. `reasoning_field`
  defaults to accepting both field names, which covers every checked provider.
- **Extra models in config** are kept by decision. No named provider needs them.
- **Chat Completions reasoning** is shown and not replayed, and no reasoning effort is sent.
- **One Endpoint per profile.** A gateway that speaks both styles needs two entries, and
  switching between them loses reasoning replay, as any profile switch does.
- **The model picker reads model names at startup and on `/reload`.** A list refreshed during a long
  session appears after the next `/reload` or a restart. Prices and limits follow the refresh.
- **Body fields** can send anything Miso does not set. A provider that rejects unknown fields
  fails at request time.
- **Every snippet was checked against the provider's documentation; the Cloudflare live check is still pending.**

## Open Questions

1. Which Cloudflare models work on the unified endpoint with text and tool calls, and does it
   honour a request for stream usage? Without it, cost shows as incomplete.
2. Does Together honour a request for stream usage? Its documentation does not say.
3. Answered. Reasoning from a Chat Completions provider is shown through the reasoning summary
   path, and a reasoning item is saved.
4. No release tag exists today (checked 2026-12-17), so `MIN_SUPPORTED` stays `0.1.0`. Re-check
   the tags at merge.
5. Superseded. The work is delivered as stacked draft PRs, one per phase; see the first entry in
   `decisions.md`. (It first said: one commit per task on `feat/provider-cf-ai-gateway`, in PR #101.)

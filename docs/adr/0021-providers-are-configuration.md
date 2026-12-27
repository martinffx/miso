# ADR-0021: Providers Are Configuration

## Status

Accepted. Amended with a Provider Kind section once `claude-agent` ([ADR-0019](0019-claude-process-as-a-cache.md)) was merged in. Builds on [ADR-0003](0003-type-driven-simplification-and-file-size.md), [ADR-0008](0008-event-driven-layered-architecture.md) and [ADR-0010](0010-stateless-provider-calls.md). Supersedes the Cloudflare provider design in [`docs/specs/2026-12-10-provider-cloudflare/design.md`](../specs/2026-12-10-provider-cloudflare/design.md).

## Context

Miso can use many inference providers and gateways, and each speaks one of a few wire formats: OpenAI Responses, OpenAI Chat Completions, Anthropic Messages or Decisions. Providers are a closed, `Copy` enum (`ProviderKind`). Adding Cloudflare as a provider took about 1,500 lines: an enum variant, a protocol change, an auth command, a config table, an Endpoint Table and a hand-written model list that goes stale. Five behaviour sites depend on the enum: building the provider, resolving credentials, looking up models.dev data, listing models and labelling the picker. A provider name is already stored in Sessions and crosses the daemon Protocol as a string.

The repository removed custom endpoints on purpose in June 2026. The provider transport refactor ([`docs/specs/2026-06-10-provider-config-auth/design.md`](../specs/2026-06-10-provider-config-auth/design.md)) put "Custom endpoint configuration" out of scope and removed the top-level `endpoint` key beside a fixed provider ID; commit `89e3ec34` added the error `config key 'endpoint' has been removed; custom OpenAI endpoints are no longer supported`. No ADR recorded that choice; the spec and the config error are what remain, and [`docs/specs/2026-12-01-agent-daemon/decisions.md`](../specs/2026-12-01-agent-daemon/decisions.md) notes that custom endpoints were removed on purpose.

## Decision

- **A Provider is configuration.** Each Provider Profile has a Provider Definition: a base URL, an Endpoint (`responses` or `chat_completions`), a credential, a models.dev mapping, optional extra models and request overrides (headers, body fields and Chat Completions switches). Config load parses `[providers.<name>]` into a Provider Table (at startup and on `/reload`) and rejects a bad name, URL, Endpoint, switch or body field with an error naming the key.
- **Provider names are open.** Any non-empty name without `/` is valid; `openai`, `openrouter`, `openai_oauth` and `openai_api_key` are reserved for the built-in profiles. The name is stored in Sessions and crosses the daemon Protocol as a plain string. A stored Model ID whose provider is absent from config opens on the default model with a warning, as a Model ID that cannot be read does today; its Reasoning Items are kept and never replayed.
- **Built-in profiles keep code.** `openai` and `openrouter` are Provider Definitions written in code because they carry behaviour config cannot express: OAuth login, billed-cost reporting and Decisions. Their model lists come from models.dev. A configured profile reads its token from the environment variable named in its definition; stored credentials for configured profiles are out of scope, so `miso auth` stays for the built-ins.
- **Open configuration is not the custom endpoint of June 2026.** The removed key was a bare URL beside a fixed provider ID. It named no credential, Endpoint, mapping or limits, gave a second way to say where a profile sends requests, and the profile stayed closed to other providers. A configured Provider Profile is one complete named definition, parsed and validated once at load, with its credential, Endpoint, models.dev mapping and overrides together, and a name that Sessions can store. The old top-level `api_key` and `endpoint` keys remain rejected. A gateway that speaks both Endpoints needs one Provider Profile per Endpoint.
- **URL Overrides for built-ins are an exception.** `[openrouter] url` and `[openai] url` replace a built-in profile's base URL for model calls. They reopen the custom endpoint concern: requests and the credential go to the override. Each logs one warning when it starts or changes, the clients do not follow redirects, and `[openai] url` with an OAuth login fails when the provider is built. OpenRouter's Decisions calls and model lookup keep OpenRouter's addresses.
- **Calls stay stateless (ADR-0010).** A Responses Provider Definition rejects `previous_response_id` and `conversation` as body fields; every request carries the whole Prompt Projection.
- **Only Responses and Chat Completions are configurable.** Anthropic Messages and Decisions for configured profiles are later designs.

## Provider Kind

A Provider Profile is reached one of two ways, its **Provider Kind**: over an HTTP API (`ProviderKind::Http`, a Provider Definition in the Provider Table) or by driving a local agent process (`ProviderKind::ClaudeAgent` today; ACP agents later, each as its own variant when they are built). HTTP providers are configuration. An agent provider is written in code: `claude-agent` has no URL, Endpoint or credential Miso holds, so it cannot be a Provider Definition, and the Provider Table stays HTTP-only.

- **One resolver.** `ProviderKind::resolve(&ProviderId, &ProviderTable)` is the only place a profile name becomes a Provider Kind: `claude-agent` is `ClaudeAgent`, a name in the table is `Http`, anything else is no profile. The provider factory, credential status, the pickers, the Saved Default and stored-model checks and the model catalog all call it, so no caller compares names.
- **`claude-agent` is reserved.** Config rejects `[providers.claude-agent]` like the other built-in names. `ProviderId` stays open and stored names stay plain strings.
- **Models come from models.dev.** `claude-agent` maps to the `anthropic` provider: the pickers list its models and the usage meter and compaction use their context windows. The cost is an API-equivalent estimate, because a Claude plan is not billed per token. Claude Code's own aliases (`opus`, `sonnet`, `haiku`, `fable`) still work as Model IDs, since Claude Code resolves them, but they have no window or cost.
- **Why this is not the rejected "closed enum plus one open variant".** That option kept every provider a case of one enum, so adding a provider meant a new variant. This enum separates transports, not providers: every HTTP provider, built-in or configured, is still configuration behind the one `Http` variant, and only a new way of reaching a provider (a process rather than a URL) adds a variant.

## Considered Options

- **A closed enum plus one open variant.** Rejected: built-in and configured providers would stay two kinds of thing, and `src/config.rs` would grow.
- **A global provider name table.** Rejected: it adds global state that must follow config re-saves, and tests that run in parallel would share it.
- **A bare custom endpoint key.** Rejected in June 2026 and again here: it leaves credential, Endpoint, mapping and model list undecided and gives a second way to configure the same profile.
- **Configuration only, with no built-in profiles.** Rejected: OAuth login, billed-cost reporting and Decisions cannot be expressed in config.
- **A providers table with no URL Overrides.** Rejected by decision: a proxy for a built-in profile remains useful; the costs are one startup warning, no redirects, and an error for OAuth with `[openai] url`.

## Consequences

- Adding a provider is a config entry; adding a built-in profile is one definition in `crates/core/src/config/providers.rs`, not an enum variant. A new Endpoint family still adds a ProviderClient.
- Bad configuration fails at load with the faulty key named; a missing credential variable leaves the profile unavailable with a hint naming it and fails a call naming it.
- Sessions and the daemon Protocol keep their format; an unknown provider name in a stored Session no longer makes the log unreadable.
- The named provider entries rest on provider documentation; the Cloudflare live check is follow-up.
- A model picker list is read at startup and on `/reload`; a models.dev refresh during a long run appears after the next `/reload` or restart, while prices and limits follow the refresh. A model missing from the cache still works without price or limits and logs a warning.
- `/reload` applies the Provider Table to the running daemon: the pool builds a changed definition again and keeps an unchanged one (a Claude Process is not restarted), new Sessions and the pickers use the new table, an idle Session on a changed provider rebuilds it before its next call, and a Session with a turn running keeps its provider and takes the change on a later `/reload`. Credentials still come from the daemon's own environment, so a variable exported afterwards needs `/restart`.
- Built-in URL Overrides put a credential on a URL that only a startup warning announces; a configured profile that maps to `openrouter` or `openai` models.dev data reaches the same proxy without that cost.

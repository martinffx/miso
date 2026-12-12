# Providers and auth

Decisions: ADR-0010 (stateless calls), ADR-0008 (Agent reaches models only through `trait Provider`), ADR-0002 (private store permissions). Vocabulary: `src/provider/CONTEXT.md`, `src/auth/CONTEXT.md`.

## Provider layer

- `trait Provider` (`src/provider/trait_def.rs`): `stream(&CallScope, &PromptProjection, &CallSettings)`, returning a `Send` stream of `ProviderEvent` that ends in `Done` or `Error` (`src/provider/types.rs`, with `ProviderError`). Mapping to wire types happens inside the impl and nowhere else. `end_session(session_id)` tells a provider to drop what it keeps for a Session; the default does nothing.
- `OpenAiProvider` (`src/provider/openai.rs`, `for_api_key` and `for_oauth`) and `OpenRouterProvider` (`src/provider/openrouter.rs`) are thin; both call `ResponsesClient` (`src/provider/responses_client/`: `request.rs` builds, `events.rs` decodes). A backend differs only by its `ResponsesBackendPolicy`. SSE framing is `src/provider/sse.rs`; HTTP error mapping is `src/provider/http_errors.rs`.
- `ResponsesClient::stream` is shared by OpenRouter and Cloudflare. `ChatClient` (`src/provider/chat_client/`: `request.rs` builds, `events.rs` decodes) speaks Chat Completions and drops reasoning.
- `CloudflareProvider` (`src/provider/cloudflare.rs`) holds one gateway URL and an Endpoint Table (`RESPONSES_MODELS`): listed models go to `ResponsesClient`, the rest to `ChatClient`. Config is `[cloudflare] url` (`src/config/cloudflare.rs`).
- `ClaudeAgentProvider` (`src/provider/claude_agent.rs`) runs the user's own `claude` through `crates/claude-agent`, which owns the process and its protocol and knows nothing of Miso. `events.rs` maps messages to `ProviderEvent`s; `history.rs` decides what is new to the process. Prompts go over stdin, never argv, and no content is logged. Tests use the scripted `claude` in `src/provider/claude_agent/tests/bin/`. What real Claude Code does is recorded in `docs/specs/2026-12-16-claude-agent/spike.md`.
- Stateless (ADR-0010): `build_request` sends the whole projection with `store: false`. Replayable continuity (reasoning items) is stored in the Session, not server-side. Do not add `previous_response_id`. The one exception is the Claude Process, a cache only ([ADR-0019](../../../../docs/adr/0019-claude-process-as-a-cache.md)).
- `ActiveProvider` (enum: OpenAi, OpenRouter, ClaudeAgent, Cloudflare) and `ProviderPool` in `src/provider/factory.rs`: `build_provider` pairs a `ProviderKind` with a `ResolvedAuth`; the pool resolves credentials lazily per provider and caches them. The Agent switches provider only while idle (`ActiveChoice::set_model` in `src/agent/agent_loop/active_choice.rs`).

## Models

`ModelId` (`<provider>/<model>`, `src/config.rs`) is parsed once. The catalog is `models_for_provider` in `src/config.rs`; the slash picker reads it (`src/ui/realm/slash/catalog.rs`). Default: `DEFAULT_MODEL`. `/model` sends `Command::SetModel`.

## Auth

- Credential sources and resolution: `src/auth.rs` (`AuthStore`, `AuthRecord`, `ResolvedAuth`, `resolve_credentials_for_provider`, `credential_status`, `SecretValue` which redacts in `Debug`). OpenAI prefers a stored ChatGPT OAuth login and falls back to `OPENAI_API_KEY`; OpenRouter uses `OPENROUTER_API_KEY` or a stored key; Cloudflare uses `CLOUDFLARE_API_TOKEN` or a stored token.
- OAuth flow, JWT checks and refresh: `src/auth/openai_oauth.rs` (`authorize_and_store`, `refresh_oauth_record_if_needed`).
- The auth file is `auth_store_path()` (local data dir) written `0600` (`write_to`). CLI entry points: `miso auth openai|openrouter|cloudflare` in `src/cli.rs`.
- `claude-agent` has no credential in Miso (`ResolvedAuth::ClaudeCode`). `CredentialStatus::readiness` is the one rule for whether a status may refuse a provider; for `claude-agent` it never does.
- `credential_status` is pure over an injected store and env, so the Provider Picker never touches the network.

## Add a provider

Model: `728a655` (OpenRouter on the shared Responses client) for the backend, `6f24603` (provider-qualified Model IDs, `ProviderPool`) for switching. Auth in `7f40181`.

1. Add a `ProviderKind` variant and its `as_str`/`parse`/`ALL` arms in `src/config.rs`; add its catalog arm to `models_for_provider`.
2. Implement `Provider` in `src/provider/<name>.rs`. If it speaks the Responses API, supply a `ResponsesBackendPolicy` instead of a new client; for a Chat Completions backend use `ChatClient`.
3. Add an `ActiveProvider` variant, its `build_provider` arm and its `stream` arm in `factory.rs`.
4. Add the credential path in `src/auth.rs` (`resolve_credentials_for_kind`, `ResolvedAuth`, the env var constant, a `miso auth` subcommand in `src/cli.rs`/`src/main.rs`).
5. Tests: fake the HTTP edge as `src/provider/openai/tests.rs` and `responses_client/tests.rs` do; auth tests in `src/auth/tests.rs`.
6. Add terms to `src/provider/CONTEXT.md` or `src/auth/CONTEXT.md`; update the README and `docs/usage.md` provider list.

## Add a model

Model: `f4e26e7` (Kimi K3.1 and others added to OpenRouter).

1. Add the id to the provider's list in `models_for_provider` (`src/config.rs`). Order matters: the first entry leads the picker.
2. Update `provider_profiles_resolve_expected_model_catalogs` in `src/config/tests.rs` if it pins the list.
3. If it needs different request behaviour (for example reasoning support), change `src/provider/responses_client/request.rs` as `909d586` did for `gpt-6*`, and cover it in `responses_client/tests.rs`.
4. Update example model strings in `README.md` and `docs/usage.md` only if the default changes.

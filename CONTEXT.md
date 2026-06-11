# Context Glossary

## Provider

User-selected LLM service profile in Miso configuration. Current provider IDs are `openai_oauth`, `openai_api_key`, and `openrouter`.

## Endpoint

Provider API family used for model requests. Current endpoint family is `responses`. Planned later families are `completions` and `messages`.

## Backend

Concrete HTTP base URL selected by a provider profile. Example: OpenAI public API vs ChatGPT Codex backend.

## AuthMode

Credential shape required by a provider profile, such as `api_key` or `oauth`.

## ProviderClient

Internal HTTP client used by a provider implementation for one provider/backend/endpoint family.

## ProviderEvent

Normalized stream event emitted by the provider layer and consumed by the agent loop.

## AuthStore

Local persisted credential storage in `auth.json`.

## AuthRecord

One persisted credential record in the auth store, keyed by provider profile or credential family.

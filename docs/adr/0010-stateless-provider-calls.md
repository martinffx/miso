# ADR-0010: Provider Calls Are Stateless

## Status

Accepted. Amended by [ADR-0019](0019-claude-process-as-a-cache.md): the Claude provider keeps a process between calls, as a cache only. Every call still carries the whole Prompt Projection, and the Session stays the only source of truth.

## Context

Some provider APIs can keep conversation state on the server. The OpenAI Responses API does: with `store: true` a client can send only the new input plus a `previous_response_id`. That is cheaper per request, and it is the obvious option for anyone reading the request builder. Miso does not use it. The Session is a durable, resumable, compactable record that Miso owns (ADR-0002 governs its storage), and it has to behave the same way against every provider: OpenAI and OpenRouter today, Anthropic next.

## Decision

Every provider request is self-contained. A Provider builds it from the whole Prompt Projection, assembled from System Context and the Session's Turns, on every call, and never relies on server-held conversation state.

The Responses client meets this with `store: false` (`crates/provider/http/src/responses_client/request.rs`). An API that is stateless by design meets it as is.

Continuity data the model needs to see again is stored in the Session as provider-native Items and replayed through the projection. Today that is Responses Reasoning Items, requested with `reasoning.encrypted_content` so they can be replayed without server storage. A new provider stores its own equivalent the same way, instead of keeping it in provider-side state.

For providers that cache prompt prefixes, the projection keeps a stable prefix and appends new Turns at the end (the Cache Prefix in `CONTEXT.md`).

## Consequences

The Session is the only source of truth. Resume, continue and compaction are local operations on Miso's own data, a Session survives a provider outage or switch, and no conversation content is retained server-side by design. Adding a provider means implementing `trait Provider` (ADR-0008) against this rule, not reopening it.

Each request carries the full history, so token volume and latency grow with the conversation until compaction runs. Savings come only from provider-side prefix caching, which depends on the projection staying byte-stable at the front; changes to System Context or to how Turns are projected can silently break caching. Reasoning continuity depends on each provider returning replayable reasoning content.

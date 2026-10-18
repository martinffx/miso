# ADR-0010: Provider Calls Are Stateless

## Status

Accepted

## Context

The OpenAI Responses API can keep conversation state on the server: with `store: true` a client can send only the new input plus a `previous_response_id`. That is cheaper per request, and it is the obvious option for anyone reading the request builder. Miso does not use it. The Session is a durable, resumable, compactable record that Miso owns (ADR-0002 governs its storage), and it has to work the same way against any provider that speaks the protocol.

## Decision

Every provider request is self-contained. The request builder sets `store: false` (`src/provider/responses_client/request.rs`) and sends the whole Prompt Projection, assembled from System Context and the Session's Turns, on every call. Miso never relies on a previous response id or any other server-held conversation state.

Provider-native continuity items that the model needs to see again, such as Responses Reasoning Items, are kept in the Session and replayed in the projection. When reasoning is requested, the request asks for `reasoning.encrypted_content` so those items can be replayed without server storage.

The projection keeps a stable prefix and appends new Turns at the end, so providers can still cache the prefix (the Cache Prefix in `CONTEXT.md`).

## Consequences

The Session is the only source of truth. Resume, continue and compaction are local operations on Miso's own data, a Session survives a provider outage or switch, and no conversation content is retained server-side by design.

Each request carries the full history, so token volume and latency grow with the conversation until compaction runs. Savings come only from provider-side prefix caching, which depends on the projection staying byte-stable at the front; changes to System Context or to how Turns are projected can silently break caching. Reasoning continuity depends on the provider returning encrypted reasoning content.

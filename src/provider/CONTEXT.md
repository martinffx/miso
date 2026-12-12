# Provider

This context defines the language for the external model-service boundary and the normalized stream data emitted back into Miso. This is part of Miso's single language: product-wide terms such as UI, Agent, Session, Turn, and Provider are defined once in the root `CONTEXT.md`.

## Language

**Provider Profile**:
The named Provider selection, `openai`, `openrouter`, `claude-agent` or `cloudflare`. Startup config and `/provider` choose one; `openai_oauth` and `openai_api_key` are accepted only as alternative spellings of `openai`. `openai` uses an OAuth Credential when one is stored, otherwise `OPENAI_API_KEY`. `claude-agent` serves Claude's models through the user's own Claude Code and uses no Credential Miso holds. `cloudflare` takes its credential from `CLOUDFLARE_API_TOKEN` or a stored token, and its Backend URL from `[cloudflare] url`.
_Avoid_: Credential, backend.

**Model ID**:
A Provider Profile plus a model, written `<profile>/<model>` such as `openrouter/moonshotai/kimi-k3`. Only the first segment names the Provider Profile; the rest is the model that profile is asked for. It is parsed once at the boundary and carried as one value, so a model never travels without its profile.
_Avoid_: Model selection, provider/model pair.

**Backend**:
The concrete HTTP service target used by a Provider Profile.
_Avoid_: Endpoint when referring to the host or base URL.

**Endpoint**:
The provider API family used for model interaction.
_Avoid_: Route, URL.

**ProviderClient**:
The internal client that speaks to one Provider Backend through one Endpoint family.
_Avoid_: Agent, session.

**Responses Endpoint**:
The `responses` API family used for model interaction on a Provider Backend.
_Avoid_: Chat API, route, URL.

**Decisions Model**:
A model that answers typed questions about a state with per-option probabilities and no free text, served only by a Decisions Endpoint. The Provider reports which Endpoint serves a model; a model whose Endpoint cannot be determined is treated as a Responses model.
_Avoid_: Chat model, classifier.

**Decisions Endpoint**:
The one-shot, non-streaming API family that takes a state plus choice questions and returns an answer per question: a chosen option with its probabilities, or a refusal.
_Avoid_: Responses Endpoint, route, URL.

**Responses ProviderClient**:
The internal client that sends `Prompt Projection` to a Backend's `Responses Endpoint` and normalizes the stream into `ProviderEvent`s.
_Avoid_: Provider, Agent, session.

**Chat Completions Endpoint**:
The `chat/completions` API family used for model interaction on a Provider Backend.
_Avoid_: Responses Endpoint, route, URL.

**Chat ProviderClient**:
The internal client that sends `Prompt Projection` to a Backend's `Chat Completions Endpoint` and normalizes the stream into `ProviderEvent`s. It carries no `Responses Reasoning Items`.
_Avoid_: Provider, Agent, session.

**Endpoint Table**:
The per-model choice of `Endpoint` within one Provider Profile. Models not listed use the `Chat Completions Endpoint`.
_Avoid_: Route table, model map.

**ProviderEvent**:
The normalized stream output emitted by the Provider boundary.
_Avoid_: Durable Session item.

**Tool Call Event**:
A ProviderEvent that carries the Provider-issued call identity, tool name, and arguments for Agent-owned execution.
_Avoid_: Tool Item, which is the durable Agent record.

**Stop Reason**:
The normalized reason a Provider finished generating output.
_Avoid_: Session status.

**Prompt Projection**:
The provider-facing input assembled from System Context, Session Turns, and native provider-continuity items such as Responses Reasoning Items and function calls with correlated outputs.
_Avoid_: Transcript, Session history, request body when the domain boundary matters.

Settled Tool Items project their correlated call and common result in history order,
independently of execution order. Open calls do not enter Prompt Projection, and
cancelled or interrupted ones enter it only in a Stopped Reply. Results include model-facing text and structured data, excluding
UI-only metadata. Domain error codes are owned by implementations.

The Agent snapshots eligible definitions from its Tool Registry for each Provider
call. Both Responses backends serialize those definitions in registration order;
they do not construct their own catalog. Plan Mode advertises `read`; code and
custom Modes advertise all current built-ins through registration metadata.

**Responses Reasoning Item**:
An OpenAI Responses native reasoning output item retained for future provider calls. It may carry encrypted reasoning content for continuity plus visible summary text for UI display.
_Avoid_: Raw chain-of-thought, thinking text.

**Call Scope**:
Where one Provider Call comes from: the Session it serves, that Session's Workspace Root and Client Environment, and whether the call is part of its conversation or an Auto Approval review of it.
_Avoid_: Request context, session context.

**Claude Process**:
A running Claude Code that makes Claude's model calls for one Session, or for one review. It only remembers what it has been told: the Session can always replace it.
_Avoid_: Claude session, Agent, Subagent, server.

**History Replay**:
The conversation so far, given as text to a Claude Process that has not seen it. What the current Provider Call submits follows it as new; everything else, a Stopped Reply included, is history.
_Avoid_: Resume, restore, transcript, Compaction.

**Stopped Reply**:
What an Interrupted Assistant Turn leaves out of the conversation: its cancelled or interrupted calls, or that it had said nothing yet. It tells Claude which work was cut off, so that it is not taken for a new request. Other Providers are not sent it.
_Avoid_: Cancelled turn, failed reply, partial reply (text that did come out is ordinary Assistant text).

## Diagram

### Projection Dataflow

```mermaid
flowchart LR
    SystemContext[System Context]
    SessionTurns[Session Turns]
    ReasoningItems[Responses Reasoning Items]
    PromptProjection[Prompt Projection]
    ProviderRequest[Provider Request]
    Provider[Provider]
    ProviderEvents[Provider Events]
    Agent[Agent]
    Session[Session]
    SessionProjection[Session Projection]
    UI[UI]
    SessionStore[Session Store]

    SystemContext --> PromptProjection
    SessionTurns --> PromptProjection
    ReasoningItems --> PromptProjection
    PromptProjection --> ProviderRequest
    ProviderRequest --> Provider
    Provider --> ProviderEvents
    ProviderEvents --> Agent
    Agent --> Session
    Session --> SessionProjection
    SessionProjection --> UI
    Session --> SessionStore
```

## Example Dialogue

Developer: "What does `openrouter/moonshotai/kimi-k3` name?"

Domain expert: "A `Model ID`: the `openrouter` Provider Profile and its model `moonshotai/kimi-k3`."

Developer: "Is `openrouter` a backend or a provider?"

Domain expert: "It is a `Provider Profile`. A `Backend` is the concrete service target selected by that profile."

Developer: "What does the provider stream back to the agent?"

Domain expert: "`ProviderEvent`s. The provider normalizes its wire format before the Agent sees it."

Developer: "Does Endpoint mean the full URL?"

Domain expert: "No. `Endpoint` means the provider API family, such as `responses`."

Developer: "If both OpenAI and OpenRouter use `responses`, are they the same provider?"

Domain expert: "No. They are different `Backend`s behind different `Provider Profile`s. They can still share one `Responses ProviderClient` shape because the endpoint family is the same."

# Provider

This context defines the language for the external model-service boundary and the normalized stream data emitted back into Miso. This is part of Miso's single language: product-wide terms such as UI, Agent, Session, Turn, and Provider are defined once in the root `CONTEXT.md`.

## Language

**Provider Profile**:
A named Provider selection. Any name is a Provider Profile: `openai` and `openrouter` are built-in profiles whose definitions are written in code, `claude-agent` serves Claude's models through the user's own Claude Code and uses no Credential Miso holds, and every other profile is defined in config. `openai_oauth` and `openai_api_key` are accepted only as alternative spellings of `openai`. `openai` uses an OAuth Credential when one is stored, otherwise `OPENAI_API_KEY`.
_Avoid_: Credential, backend.

**Provider Name**:
The name of a Provider Profile: non-empty and without `/`, stored in Sessions and written as the first segment of a Model ID. Any such name is valid.
_Avoid_: Custom provider key, profile identifier.

**Provider Definition**:
The URL, Endpoint, credential, models.dev mapping, extra models and request overrides of a Provider Profile. A built-in profile's definition also names the behaviour config cannot express: OAuth login, billed-cost reporting and Decisions.
_Avoid_: backend config.

**ACP Profile**:
A Provider Profile that names a user-configured executable and its literal arguments for the Agent Client Protocol. The agent manages its own login and selects its own model when the Model ID ends in `/default`.
_Avoid_: HTTP Provider Definition, editor connection.

**Provider Kind**:
How Miso reaches a Provider Profile. Each profile uses one of HTTP, Claude Code or the Agent Client Protocol.
_Avoid_: Provider type, provider enum.

**Provider Table**:
The built-in and configured HTTP profiles with their URL Overrides, together with the user's ACP Profiles. Miso recognizes `claude-agent` separately.
_Avoid_: Provider registry, provider enum.

**models.dev Mapping**:
The ordered models.dev providers a Provider Definition maps to; `claude-agent` maps to `anthropic`. A Provider Profile lists their models, and a model's price and context window come from the first mapped provider that has it.
_Avoid_: Provider catalog, model list.

**URL Override**:
A base URL written in config for a built-in Provider Profile, replacing the URL its Provider Definition carries in code for model calls. Only `openrouter` and `openai` accept one, and a URL Override logs a warning when it starts or changes (at startup and on `/reload`).
_Avoid_: Custom endpoint, provider URL.

**Credential Header**:
How a Provider Definition places its token on each request: as an `Authorization: Bearer` header, or raw in a header the config names.
_Avoid_: Auth header, token header.

**Request Override**:
The extra headers and request-body fields a Provider Definition adds to every request of its Provider Profile.
_Avoid_: Custom headers, provider options.

**Endpoint Switch**:
A setting on an Endpoint that changes what a request carries or how a response is read, and that can be set only on that Endpoint. On the Chat Completions Endpoint they are the Reasoning Field and Stream Usage. The output-token-limit field is reserved, can be set only on the Chat Completions Endpoint, and has no effect yet.
_Avoid_: Provider switch, flag.

**Reasoning Field**:
The response field that carries reasoning text on a Chat Completions Endpoint: `reasoning` or `reasoning_content`. Without a choice, text in either is read.
_Avoid_: Thinking field, reasoning mode.

**Stream Usage**:
Whether a Chat Completions Endpoint is asked for token usage in the stream. It is an Endpoint Switch, on by default.
_Avoid_: Usage reporting, stream option.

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
The one-shot, non-streaming API family that takes a state plus choice questions and returns an answer per question: a chosen option with its probabilities, or that the model declined to answer.
_Avoid_: Responses Endpoint, route, URL.

**Responses ProviderClient**:
The internal client that sends `Prompt Projection` to a Backend's `Responses Endpoint` and normalizes the stream into `ProviderEvent`s.
_Avoid_: Provider, Agent, session.

**Chat Completions Endpoint**:
The `chat/completions` API family used for model interaction on a Provider Backend.
_Avoid_: Responses Endpoint, route, URL.

**Chat ProviderClient**:
The internal client that sends `Prompt Projection` to a Backend's `Chat Completions Endpoint` and normalizes the stream into `ProviderEvent`s. It reads reasoning from its Reasoning Field and sends no reasoning on later calls.
_Avoid_: Provider, Agent, session.

**ProviderEvent**:
The normalized stream output emitted by the Provider boundary.
_Avoid_: Durable Session item.

**Tool Call Event**:
A ProviderEvent that carries the Provider-issued call identity, tool name, and arguments for Agent-owned execution.
_Avoid_: Tool Item, which is the durable Agent record.

**Refusal**:
A reply that turns a Provider Call or a Decisions request away for load, so that the same one may be accepted later. It is not a used-up quota, and not a Decisions Model declining to answer a question, which is an answer.
_Avoid_: Rejection (a request to the Agent that changed nothing).

**Provider Pause**:
The time a Provider holds back every call to one model after it was refused for load.
_Avoid_: retry loop, cooldown, throttle.

**Stop Reason**:
The normalized reason a Provider finished generating output.
_Avoid_: Session status.

**Prompt Projection**:
The provider-facing input assembled from System Context, Session Turns, and native provider-continuity items such as Responses Reasoning Items and function calls with correlated outputs.
_Avoid_: Transcript, Session history, request body when the domain boundary matters.

Settled Tool Items project their correlated call and common result in history order,
independently of execution order. Open calls do not enter Prompt Projection, and
a cancelled call of the model's enters it only in a Stopped Reply. One that a restart interrupted
projects with a result saying it may have partially run, however its turn ends; any other
interrupted one enters only in a Stopped Reply. Results include model-facing text and structured data, excluding
UI-only metadata. Domain error codes are owned by implementations.

The Agent snapshots eligible definitions from its Tool Registry for each Provider
call. Every Provider backend serializes those definitions in registration order;
they do not construct their own catalog. Plan Mode advertises every built-in but
`write` and `edit`; code and custom Modes advertise them too, through registration metadata.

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
What an Interrupted Assistant Turn leaves out of the conversation: its cancelled or interrupted calls (not those a restart interrupted, which project as calls however the turn ends), or that it had said nothing yet. It tells Claude which work was cut off, so that it is not taken for a new request. Other Providers are not sent it.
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

Developer: "What defines a provider other than `openai` and `openrouter`?"

Domain expert: "Its `Provider Definition`: the URL, `Endpoint`, credential, models.dev mapping, extra models and request overrides of its `Provider Profile`."

Developer: "What does the provider stream back to the agent?"

Domain expert: "`ProviderEvent`s. The provider normalizes its wire format before the Agent sees it."

Developer: "Does Endpoint mean the full URL?"

Domain expert: "No. `Endpoint` means the provider API family, such as `responses`."

Developer: "If both OpenAI and OpenRouter use `responses`, are they the same provider?"

Domain expert: "No. They are different `Backend`s behind different `Provider Profile`s. They can still share one `Responses ProviderClient` shape because the endpoint family is the same."

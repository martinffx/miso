# Miso

Miso is a terminal coding-agent interface. This context defines the project language for provider configuration, the user-facing agent experience, and UI architecture terms that carry product meaning.

## Provider Glossary

**Provider**:
User-selected LLM service profile in Miso configuration. Current provider IDs are `openai_oauth`, `openai_api_key`, and `openrouter`.

**Endpoint**:
Provider API family used for model requests. Current endpoint family is `responses`. Planned later families are `completions` and `messages`.

**Backend**:
Concrete HTTP base URL selected by a provider profile. Example: OpenAI public API vs ChatGPT Codex backend.

**AuthMode**:
Credential shape required by a provider profile, such as `api_key` or `oauth`.

**ProviderClient**:
Internal HTTP client used by a provider implementation for one provider/backend/endpoint family.

**ProviderEvent**:
Normalized stream event emitted by the provider layer and consumed by the agent loop.

**AuthStore**:
Local persisted credential storage in `auth.json`.

**AuthRecord**:
One persisted credential record in the auth store, keyed by provider profile or credential family.

## Language

**Miso**:
The terminal application that hosts the coding-agent experience.
_Avoid_: App, client, shell when referring to the product.

**Agent**:
The assistant that receives user instructions, produces responses, and may request tool execution. The agent owns the structured conversation history.
_Avoid_: Bot, model, LLM when referring to the whole assistant workflow.

**Composer**:
The interactive text area where the user writes the next instruction for the agent.
_Avoid_: Prompt box, input field, editor.

**Native scrollback**:
The terminal emulator's own scrollable history, not an in-application transcript buffer. Finalized conversation output should remain visible there after Miso exits.
_Avoid_: Transcript, history pane, scroll view.

**Viewport**:
The live terminal region Miso actively redraws while it is running. It contains in-flight output and interactive controls, but not the already-finalized scrollback record.
_Avoid_: Screen, canvas, window.

**Transcript**:
The structured conversation record used by the agent. The UI does not own the transcript; it displays live output and commits finalized text to native scrollback.
_Avoid_: Scrollback, viewport history.

**Tool call**:
An agent-requested operation outside normal text generation, such as reading files or running a command.
_Avoid_: Action, function call, job.

**Approval**:
The user's decision to allow or deny a proposed tool call.
_Avoid_: Confirmation, permission prompt.

**Agent command**:
A request from the UI boundary to the agent boundary, such as submitting user text, running a tool, or interrupting in-flight work.
_Avoid_: UI command, component command.

**Agent event**:
An event emitted by the agent boundary into the UI, such as a token delta, proposed tool call, tool result, completion, or error.
_Avoid_: Callback, message when the distinction from user input matters.

**Migration**:
The replacement of Miso's custom UI architecture with tui-realm as the UI framework. Migration is not limited to adopting individual widgets.
_Avoid_: Audit, wrapper, component-only adoption.

## Example Dialogue

Developer: "When the agent streams a response, does the UI append it to the transcript?"

Domain expert: "No. The agent owns the transcript. The UI shows the live tail in the viewport, then commits finalized text to native scrollback."

Developer: "If a tool call is proposed, where does approval happen?"

Domain expert: "Approval is an interactive UI decision. If allowed, the UI sends an agent command to run the tool; the agent later emits a tool-result event."

Developer: "Does migration mean we keep the old reducer and just use tui-realm widgets?"

Domain expert: "No. Migration means tui-realm becomes the UI framework. Any old custom architecture is transitional only."

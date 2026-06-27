# Provider Session Projection

Status: draft for review

## Problem

Miso has an Agent-owned `Session` model and an OpenAI Responses transport, but the provider-facing projection is still too thin. It maps Session Turns into provider messages without representing the stable System Context prefix, runtime Mode selection, or Responses-native reasoning continuity items.

Users need to switch agent behavior at runtime between task-focused Modes, starting with `code` and `plan`, without manually managing Skills. Provider requests also need to use the Responses API shape correctly: stable System Context must stay byte-identical at the front, while volatile Session Turns stay at the tail.

The first version should keep the model simple and provider-consistent. It should rely on deterministic replay plus OpenAI prefix caching, not OpenAI `previous_response_id` continuation.

## Scope

**In scope:**

- Add runtime Mode selection with built-in `code` and `plan` Modes.
- Discover configurable Modes from Markdown files in the config root's `prompts/*.md` directory.
- Add `/mode` picker UX, similar to `/model`.
- Add `Shift-Tab` Mode cycling.
- Keep active Mode runtime-only, not persisted in the durable Session.
- Expand provider-facing Prompt Projection to include System Context, Session Turns, and Responses-native reasoning items.
- Keep cache-stable ordering: stable System Context first, dynamic Session Turns last.
- Add OpenAI Responses request fields needed for System Context and reasoning continuity:
  - `instructions`
  - `include = ["reasoning.encrypted_content"]` when reasoning is enabled
- Parse visible reasoning summaries into durable Reasoning Items displayed as Thinking in the UI.
- Persist and replay Responses reasoning items, including encrypted content, for future provider calls.
- Preserve deterministic serialization constraints for future tools and agents.

**Out of scope:**

- OpenAI `previous_response_id` continuation.
- Provider Continuation ID metadata.
- Raw hidden chain-of-thought.
- Raw readable chain-of-thought.
- Tool execution.
- Tool schema design.
- Agent definitions as separate runtime entities.
- Automatic Mode inference from user text.
- Persisting active Mode with the Session.
- Hot-reloading `miso.toml` or prompt files while Miso is running.
- Full custom Prompt editor UI.
- Compaction implementation.

## User Stories

**US-1: Switch prompt behavior at runtime**

- As a user, I want to switch between `code` and `plan` Modes while Miso is running, so that the Agent adapts to my current task without requiring Skill management.
- Given Miso is open, when I run `/mode` and select `plan`, then future provider calls use the `plan` Prompt as System Context.
- Priority: must.

**US-2: Cycle Modes quickly**

- As a user, I want `Shift-Tab` to cycle Modes, so that I can change behavior without opening a picker.
- Given the active Mode is `code`, when I press `Shift-Tab`, then the next configured Mode becomes active for future provider calls.
- Priority: must.

**US-3: Keep provider context stable**

- As a user, I want repeated provider calls to preserve stable request prefixes, so that request behavior is deterministic across turns.
- Given the active Prompt body has not changed, when I send another turn, then the OpenAI request keeps the rendered System Context byte-identical in `instructions` and sends Session Turns after it in `input`.
- Priority: must.

**US-4: Keep provider behavior consistent**

- As a developer, I want provider calls to use deterministic replay instead of provider-specific continuation state, so that OpenAI and OpenRouter share the same Session projection semantics.
- Given a Session contains mixed provider history, when a provider call starts, then Miso builds a provider-specific request from the same Prompt Projection rather than relying on a prior provider-native response id.
- Priority: must.

**US-5: Show visible thinking summaries**

- As a user, I want provider-visible reasoning summaries to appear live when available, so that I can see useful planning context without exposing hidden chain-of-thought.
- Given OpenAI streams or returns a reasoning summary, when Miso receives it, then the active Assistant Turn contains a Reasoning Item displayed as Thinking in the UI.
- Priority: should.

## Constraints

- The Agent owns the canonical `Session`.
- The UI renders a `Session Projection`; it must not own prompt history.
- Active Mode is runtime state only.
- Mode changes do not create Session Turns or durable Items.
- Durable Session records must not persist active Mode.
- Future calls after resume use the new run's configured/default Mode unless the user switches again.
- A Mode only changes System Context in this slice.
- Model and reasoning effort remain `CallSettings`.
- Provider Profile remains startup config.
- The stable cache prefix for this slice is the rendered System Context only.
- Dynamic data such as cwd, date, git status, model id, and chat turns must not appear before the stable Prompt body.
- If volatile runtime context is added later, it must be appended after the stable Prompt body behind a fixed byte-identical delimiter.
- The OpenAI Responses request is effectively assembled as `instructions -> tools -> input`; Miso controls contents and deterministic serialization inside those buckets.
- Tools and agents are not implemented in this slice, but future definitions must be sorted and serialized deterministically because they sit in the hot prefix after `instructions`.
- Reasoning encrypted content is provider-facing continuity state and may be durable Session state.
- Raw readable reasoning tokens are not exposed by OpenAI Responses and must not be modeled as ordinary text.

## Domain Language

**Mode**:
The runtime selection that chooses which Prompt Miso uses as System Context for future provider calls, such as `code`, `plan`, or `review`.

**Prompt**:
The System Context text body associated with a Mode, loaded from a built-in definition or configured prompt file.

**Rendered System Context**:
The exact normalized System Context bytes sent to the provider in a request.

**Reasoning Item**:
A durable assistant Item that stores visible reasoning summaries plus the provider-native encrypted content needed for OpenAI Responses continuity.

## Context

### Existing session model already has a durable home for reasoning output

- `src/agent/types.rs` defines `Session`, `Turn`, `UserTurn`, `AssistantTurn`, `SummaryTurn`, `Item`, `ResponseItem`, reasoning items, and `ToolItem`.
- `AssistantTurn::response_text()` intentionally ignores non-response Items, so provider replay and UI rendering need explicit reasoning behavior rather than accidental concatenation into assistant response text.

Implication:
- This feature can activate durable reasoning items without introducing another Session shape.
- Reasoning summaries should remain distinct Items, not become `ResponseItem` text.

### Current Prompt Projection only contains Session Turns

- `src/agent/projection.rs` defines user, assistant, and reasoning projection items.
- `prompt_turns_for_pending_call(...)` projects from Session Turns into provider-facing prompt history.
- The projection excludes streaming assistant turns and Summary Turns. Completed reasoning items are replayed as native Responses reasoning items.
- Providers consume `&[PromptTurn]`, not a richer request context.

Implication:
- The provider seam should become deeper: one `PromptProjection` should carry System Context, dynamic turns, and native reasoning items.
- Providers should not independently discover Mode or config state.

### Runtime settings already live outside durable Session data

- `CallSettings` carries `model` and `reasoning_effort`.
- `Session.settings` is skipped by serde and restored from runtime config on startup/resume.
- `src/agent/loop_task.rs` owns `runtime_settings` and updates them through `Command::SetModel`.

Implication:
- Active Mode should follow the same runtime-state pattern, but it should not be mirrored into the durable Session as if it were history.
- Mode switching should affect future provider calls only.

### Slash command and picker infrastructure already exists

- `src/ui/realm/slash/registry.rs` defines built-in slash commands.
- `src/ui/realm/slash/dispatch.rs` maps recognized slash commands to `SlashOutcome`.
- `src/ui/realm/slash/picker.rs` has generic picker state for commands, help, models, and themes.
- `src/ui/realm/model.rs` already opens model/theme pickers and sends `Command::SetModel` for selected models.
- `src/ui/realm/components/composer.rs` opens the command picker on `/` and help on `?`.

Implication:
- `/mode` should reuse the existing picker architecture.
- Mode cycling should add a focused UI message and Agent command rather than special-casing provider logic in the UI.

### Config currently has only scalar startup fields

- `src/config.rs` loads `provider`, `model`, `mode`, `theme`, `log_level`, and `reasoning_effort`.
- `Config::load_from(...)` creates a default config if missing, applies env overrides, and validates supported provider/model basics.
- There is no prompt-file discovery yet.
- `config_path()` already resolves `$XDG_CONFIG_HOME/miso/miso.toml` or `~/.config/miso/miso.toml`.

Implication:
- Prompt files should resolve relative to the same config root as `miso.toml`.

### OpenAI Responses request support is text-only today

- `src/provider/openai.rs` builds `ResponsesRequest` with `model`, `input`, `stream`, `store`, optional `instructions`, and optional `reasoning.effort`.
- `instructions` is currently a backend-specific default for the ChatGPT Codex backend.
- The request does not include active Mode System Context or encrypted reasoning continuity yet.
- The SSE parser handles `response.output_text.delta`, `response.completed`, `response.failed`, `response.incomplete`, and `[DONE]`.
- Lifecycle events such as `response.output_item.added`, `response.content_part.added`, and `response.output_item.done` are ignored.

Implication:
- System Context must replace or compose with the current backend default instructions at the provider request boundary.
- Visible reasoning summaries need new normalized provider events and Agent handling.
- Unknown Responses lifecycle events should remain tolerated.

### OpenAI Responses replay is prefix-sensitive

- For Responses, Miso does not control top-level bucket order; the practical order is `instructions -> tools -> input`.
- Stable content belongs in `instructions` and future deterministic tool definitions.
- Volatile Session Turns belong in `input`.

Implication:
- Prompt file canonicalization must be deterministic.
- Native reasoning items must be replayed as native reasoning items, not flattened into assistant text.

## Architecture

Use deterministic replay with stable System Context and native reasoning continuity.

The functional core owns:

- Mode definitions and selection rules;
- Prompt body canonicalization;
- Prompt Projection construction;
- Session mutation helpers for Reasoning Items.

The effectful edge owns:

- reading `miso.toml` and prompt files;
- UI slash command and key handling;
- OpenAI request construction and SSE parsing;
- OpenRouter request construction.

Primary modules:

- `PromptModeRegistry`: startup-loaded registry of built-in and configured Modes.
- `PromptProjection`: provider-facing projection built from active Mode plus Agent-owned Session state.
- `Provider` adapters: convert one `PromptProjection` into provider wire requests.
- Agent loop runtime state: tracks current Mode and call settings.

The provider seam should become:

```rust
fn stream(
    &self,
    session_id: Uuid,
    projection: &PromptProjection,
    settings: &CallSettings,
) -> impl Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send;
```

This keeps providers from depending on raw Session state, UI state, or config-loader details.

## Config Design

Default config should include:

```toml
provider = "openai_oauth"
model = "openai/gpt-5.5"
mode = "code"
theme = ""
log_level = "info"
```

Configured Modes are discovered from Markdown files in the config root's `prompts/` directory. The filename stem is the Mode id, and the first Markdown H1 is the picker label. If a file has no H1, its Mode id is also used as the label.

```toml
mode = "review"
```

Prompt files resolve under:

```text
$XDG_CONFIG_HOME/miso/prompts/review.md
~/.config/miso/prompts/review.md
```

Rules:

- Built-in Mode IDs are `code` and `plan`.
- `mode` selects the startup default Mode.
- `prompts/<id>.md` registers or overrides a Mode.
- `prompts/code.md` and `prompts/plan.md` explicitly override built-ins.
- Picker values are plain IDs such as `code`, `plan`, and `review`.
- Only `.md` files directly under `prompts/` are discovered.
- Prompt symlinks must not escape the config root's `prompts/` directory.
- `mode = "missing"` fails startup if no built-in or configured Mode has that ID.
- Config and prompt files are read at startup only in this slice.
- Env override for Mode may be added as `MISO_MODE` if consistent with existing scalar overrides.

Prompt body canonicalization:

- Normalize line endings to `\n`.
- Strip trailing whitespace-only lines.
- End the rendered Prompt with exactly one `\n`.
- The exact rendered System Context sent to providers is the exact byte string used in `instructions`.

## Prompt Projection Design

Introduce:

```rust
pub struct PromptProjection {
    pub system_context: SystemContext,
    pub turns: Vec<PromptTurn>,
}

pub struct SystemContext {
    pub rendered: String,
}

```

Projection rules:

- `system_context.rendered` is the active Mode's canonicalized Prompt body.
- No date, cwd, git status, model id, Session id, or user text may be prepended to `system_context.rendered`.
- Session Turns remain in `turns` and are sent after System Context.
- Projection continues to exclude streaming assistant turns.
- Projection continues to exclude Summary Turns until compaction defines placement.
- Reasoning Items are not replayed as assistant response text.
- Completed Reasoning Items with encrypted content are replayed as native Responses reasoning input items.

## Agent Runtime Design

Add Agent command:

```rust
pub enum Command {
    SetMode(String),
}
```

Runtime state:

```rust
struct AgentRuntimeState {
    call_settings: CallSettings,
    active_mode: PromptMode,
}
```

Operational rules:

- Startup chooses active Mode from `mode = "..."` after the registry is loaded.
- `SetMode` changes future provider calls only.
- `SetMode` does not create a Session Turn.
- `SetMode` does not persist active Mode in Session records.
- If a provider call is in flight, changing Mode does not mutate that call.
- New sessions keep the current runtime Mode.
- Resume/continue start from configured default Mode for the new process.
- Provider calls build `PromptProjection` from the current runtime Mode and current Session.

## Provider Design

### OpenAI Responses

Map `PromptProjection` to Responses:

- `projection.system_context.rendered` -> `instructions`
- `projection.turns` -> `input`
- completed reasoning items -> `input` reasoning items
- `settings.reasoning_effort` -> `reasoning.effort`
- when reasoning is enabled -> `include = ["reasoning.encrypted_content"]`

Do not send `previous_response_id` in this slice.

`store` remains `false` unless another provider feature requires changing it later.

The existing Codex backend default instructions must be reconciled with Mode Prompts. Backend default instructions are first, followed by the active Mode Prompt as System Context. OpenRouter has no backend default, so its instructions are just the active Mode Prompt.

SSE handling:

- Continue mapping `response.output_text.delta` to response text deltas.
- Capture visible reasoning summary deltas when OpenAI emits them and map them to reasoning summary deltas.
- Capture completed reasoning output items and persist encrypted content for replay.
- Continue tolerating unknown lifecycle events with trace logging.
- Continue treating malformed JSON or malformed SSE frames as parse errors.

### OpenRouter

OpenRouter remains replay-only:

- Convert System Context into the provider-compatible system-message shape if supported by the current adapter.
- Send projected Session Turns after System Context.
- Send completed reasoning items as Responses reasoning input items when present.

## Provider Event Design

Extend normalized provider events:

```rust
pub enum ProviderEvent {
    TextDelta(String),
    ReasoningSummaryDelta { provider_id: Option<String>, delta: String },
    ReasoningDone(ProviderReasoningItem),
    Done { stop_reason: StopReason },
    Error(ProviderError),
}
```

Agent handling:

- `TextDelta` appends to the active Assistant Turn's `ResponseItem`.
- `ReasoningSummaryDelta` creates or appends to the active Assistant Turn's Reasoning Item summary.
- `ReasoningDone` finalizes reasoning output and stores encrypted content for future provider replay.
- `Done` finalizes the Assistant Turn.
- `Error` interrupts the Assistant Turn and emits an Agent error as today.

Session mutation helpers should hide item mutation details:

```rust
impl Session {
    pub fn append_reasoning_summary_delta(&mut self, provider_id: Option<String>, delta: &str);
    pub fn append_response_text(&mut self, delta: &str);
}
```

## UI Design

Slash command registry:

- Add `/mode`.
- `/mode` opens `PickerKind::Modes`.

Picker behavior:

- Mode picker lists built-in and configured Modes.
- Current runtime Mode is marked `[current]`.
- Selecting a Mode sends `Command::SetMode(mode_id)`.
- Selecting a Mode clears/closes the picker but does not submit composer text.

Mode ordering:

- `code`
- `plan`
- configured non-built-in Modes sorted by ID

If a configured Mode overrides `code` or `plan`, it keeps the built-in position.

`Shift-Tab` behavior:

- When no picker is open, `Shift-Tab` cycles to the next Mode in registry order.
- When a picker is open, picker behavior remains unchanged unless a later UI spec changes picker shortcuts.
- Implementation must verify the exact `tuirealm`/crossterm key variant for `Shift-Tab`, because plain `Tab` currently inserts a tab in the composer.

Status display:

- Keep minimal first slice.
- Current Mode can be shown in the picker and after selection if the existing status line has room.
- Do not render Mode changes into Session history.

## Data Model

No persisted active Mode field is added to `Session`.

No Provider Metadata is added in this slice.

Reasoning Item becomes active durable data:

```rust
pub struct ReasoningItem {
    pub(crate) id: ItemId,
    pub(crate) provider_id: Option<String>,
    pub(crate) summary: String,
    pub(crate) content: Vec<String>,
    pub(crate) encrypted_content: Option<String>,
}
```

Session records can serialize Reasoning Items because `Item` derives serde. Existing UI and provider projection behavior must be updated deliberately:

- UI projection should render Reasoning Items as Thinking cards, distinctly from Response Items.
- Provider replay should not concatenate Reasoning Items into assistant response text.

## Trade-Offs

### Approach A: Stateless replay with stable prefix

- Keep replaying the whole projected Session every call.
- Add stable System Context and native reasoning items.
- Do not use `previous_response_id`.
- Complexity: low.

Pros:

- Simple mental model.
- Consistent across OpenAI and OpenRouter.
- No provider continuation metadata.
- Works naturally with provider switching.

Cons:

- Does not use OpenAI Responses continuation benefits for reasoning models.
- Long Sessions still replay history until compaction exists.

### Approach B: OpenAI Responses continuation

- Persist and use OpenAI `previous_response_id` when possible.
- Fall back to replay when continuation is invalid.
- Complexity: medium.

Pros:

- Better fit for some OpenAI reasoning/tool workflows.
- Can reduce replay requirements in long OpenAI-only chains.

Cons:

- OpenAI-specific.
- Requires Provider Metadata and eligibility rules.
- Complicates provider switching, prompt edits, Mode changes, compaction, and resume.

### Chosen: Approach A for this slice

Deterministic replay plus stable prefix caching is the right first slice. It solves Mode switching, cache stability, and visible thinking summaries without introducing provider-native continuation semantics. `previous_response_id` can be revisited when tool-heavy Responses workflows require it.

## Testing

Config tests:

- default config includes `mode = "code"`;
- default registry includes `code` and `plan`;
- `mode = "plan"` selects plan as startup default;
- `prompts/review.md` defines configured Mode `review`;
- `prompts/code.md` overrides built-in `code`;
- Markdown H1 supplies the picker label;
- `mode = "missing"` fails startup.

Prompt canonicalization tests:

- CRLF becomes LF;
- trailing whitespace-only lines are stripped;
- rendered Prompt ends with exactly one newline;
- rendered Prompt bytes are deterministic.

Projection tests:

- rendered System Context appears in `PromptProjection.system_context`;
- dynamic Session Turns remain in `PromptProjection.turns`;
- completed Reasoning Items remain native reasoning projection items;
- active Mode is not serialized into Session JSON.

OpenAI request tests:

- `instructions` contains backend default instructions followed by rendered System Context when both exist;
- `input` contains projected Session Turns after System Context;
- `previous_response_id` is absent;
- `include = ["reasoning.encrypted_content"]` is included when reasoning effort is set.

OpenRouter request tests:

- System Context is represented as provider-compatible system context;
- Session Turns still map in order;
- native reasoning input items are preserved when present.

Agent loop tests:

- `SetMode` changes future request projection;
- `SetMode` does not create a Session Turn;
- `SetMode` does not persist into Session records;
- new sessions keep current runtime Mode;
- resume/continue use configured startup Mode.

UI tests:

- `/mode` dispatches to Mode picker;
- Mode picker marks current Mode;
- selecting Mode sends `Command::SetMode`;
- `Shift-Tab` cycles Modes when no picker is open.

Provider stream tests:

- text deltas still append Response Item text;
- reasoning summary deltas append Reasoning Item summary text;
- completed reasoning items persist encrypted content for replay;
- unknown lifecycle events remain ignored.

## Implementation Notes

- T5: Agent runtime now owns a transient active Mode id and `PromptModeRegistry`; startup passes the loaded registry plus `config.mode` through `MisoApp`/`MisoAgent` into the agent loop. `Command::SetMode` validates against the registry, emits `AgentEvent::Error` for unknown ids without changing the current Mode, and affects future `PromptProjection` construction without adding durable Session state.
- T8: Provider events now include `ReasoningSummaryDelta` and `ReasoningDone`; the Agent appends summary deltas into a distinct Reasoning Item on the active Assistant Turn while leaving `ResponseItem` text unchanged. `ReasoningDone` stores provider-native encrypted content for future Responses replay and does not finalize the Assistant Turn.
- T9: OpenAI Responses SSE parsing now maps `response.reasoning_summary_text.delta` and `response.output_item.done` reasoning items into normalized reasoning events.
- T10: UI Session Projection renders Reasoning Item summaries as Thinking cards in Assistant Item order, preserving existing adjacent response rendering and scrollback commit rules. Provider replay sends reasoning items back as native Responses reasoning input items, not assistant response content.
- T11: The UI now exposes a `/mode` Slash Command backed by startup Mode metadata from `PromptModeRegistry`. The Mode picker lists built-in and configured Modes in registry order, starts on the active Mode, and selecting a row sends `Command::SetMode`.
- T12: Shift-Tab is represented by `tuirealm::event::Key::BackTab` and now emits a `CycleMode` UI message only when the picker is inactive. Cycling sends `Command::SetMode` for the next Mode in UI metadata order and wraps to the first Mode; plain Tab keeps the existing TextArea indentation behavior.
- T13: Startup now passes the loaded `PromptModeRegistry` into `MisoAgent` for future-call behavior and passes stripped Mode id/label metadata plus `config.mode` into UI selection state. Successful Agent Mode changes emit `AgentEvent::ModeChanged`, letting the UI update its current Mode marker from Agent acknowledgment without storing Mode in the durable Session.
- T14: README now documents `mode = "code"`, built-in `code` and `plan` Modes, config-root `prompts/*.md` custom Mode discovery, `/mode`, and Shift-Tab cycling. Product context now lists Mode as Config-selected startup behavior.
- T15: Custom Modes now come directly from Markdown files under the config root's `prompts/` directory. Mode id comes from the filename stem, the picker label comes from the first Markdown H1 with id fallback, only direct `.md` files are discovered, and symlinks must remain inside `prompts/`.

## Open Questions

- Should visible thinking summaries be enabled unconditionally for OpenAI Responses, or gated by config after implementation exposes the UX cost?
- Should `MISO_MODE` be added as an environment override in the first slice, matching existing scalar config behavior?
- What exact built-in Prompt text should `code` and `plan` use?

# Terminal Coding Agent — Agent Loop Architecture

Status: draft for build
Scope: the agent loop and the session it owns — the LLM call cycle, the provider seam, and how the loop talks to the UI. Not the prompt content, tool execution, or the UI rendering (that's the UI spec). This is layer 2; the UI spec is layer 1.

## Problem

The UI spec defined a terminal coding agent's user interface (layer 1). The UI renders the conversation, accepts input, and manages scrollback. The actual agent logic — LLM calls, conversation history — lives behind a seam that the UI spec intentionally left opaque. The current implementation has a stub executor that fakes tokens. We need to replace the stub with a real agent loop that owns the session, calls the provider, and streams responses back to the model until the model stops asking for them.

## Scope

**In scope:**
- The agent loop: a long-lived async task that owns one session
- The session model: conversation log plus queued user messages
- The provider seam: a trait that normalizes wire formats
- The LLM call cycle: call model, stream response, feed back
- Cancellation: aborting in-flight work via a token, not a state machine
- Agent events (agent → UI) and commands (UI → agent)
- Config: startup TOML read once, handed to the agent at construction

**Out of scope:**
- Tool execution: tool calls are stubs for v1; the loop handles text-only responses
- Approval: no tool calls means no approval; the mechanism is stubbed for v2
- Subagents: the loop re-entry mechanism is stubbed for v2
- Prompt construction content, system prompt text, context compaction strategy
- The actual tool catalog (the catalog is a later spec)
- Multi-provider support beyond the trait (we ship one impl, draw the trait)
- UI rendering, scrollback, key routing, composer (owned by UI spec, layer 1)
- Modal overlays, slash commands, export/save (future specs)
- Mid-cycle injection of queued messages (deferred to v2)
- Session persistence (deferred to v2)

## Context

This is the `miso` Rust project. The UI layer (layer 1) is partially built. The Elm architecture is working: `State` → `update` → `view` → `Cmd`/`Msg` cycle. The `agent` module is currently just a stub executor (`executor.rs`) that fakes LLM tokens.

### Existing UI Spec (layer 1)

The UI spec defined a seam where the UI sends `Cmd` and receives `Msg`:
- `Cmd::CallLlm { user_text }` — UI asks agent to call LLM
- `Cmd::KillLlm` — UI asks agent to kill LLM stream
- `Msg::TokenDelta(String)` — agent sends streamed token
- `Msg::TurnComplete` — agent signals turn done
- `Msg::LlmError(String)` — agent signals error

The UI's turn state machine is `Idle → Streaming`. The UI spec's draft modelled the turn as a state machine in `update`, with `Cmd::CallLlm` returned by `update` to resume the cycle.

### Current Codebase

The project currently has:
- `src/main.rs` — sets up channels, spawns input and executor tasks, runs the UI app
- `src/lib.rs` — exports `agent`, `cmd`, `msg`, `ui` modules
- `src/cmd.rs` — `Cmd` enum with `CallLlm`, `RunTool`, `KillTool`, `KillLlm`, `InsertHistory`, `Quit`
- `src/msg.rs` — `Msg` enum with input, agent, lifecycle variants
- `src/ui/` — `app.rs`, `components.rs`, `input.rs`, `state.rs`, `update.rs`, `view.rs`, `mod.rs`
- `src/agent/` — `executor.rs`, `mod.rs` (stub executor only)
- `Cargo.toml` — depends on `ratatui`, `tokio`, `unicode-segmentation`

### Key Correction to the UI Spec

The UI spec's draft put the agent's control flow inside the UI: `update` returned `Cmd::CallLlm` to resume the cycle. This spec corrects that: the LLM call cycle lives in the agent loop, not the UI. The UI's `Cmd` enum shrinks to `InsertHistory` and `Quit`. The `Msg` enum is replaced by `AgentEvent` and `Command`. The UI only sends `Enqueue` and `Cancel` commands.

### What the Agent Loop Replaces

The stub executor (`src/agent/executor.rs`) currently:
- Receives `Cmd::CallLlm` and spawns a task that sends fake `Msg::TokenDelta` messages then `Msg::TurnComplete`
- Handles `Cmd::KillLlm` as no-ops
- Ignores `Cmd::InsertHistory` (handled by UI layer)

The new agent loop will replace this stub entirely. It will run as a long-lived async task, own the session as a stack local, and communicate with the UI via a new event/command protocol.

### Dependencies

The current `Cargo.toml` has minimal dependencies. The agent loop will need:
- `async-openai` (or similar) for the provider implementation
- `serde` and `serde_json` for config parsing and provider responses
- `toml` for config parsing
- `tokio` (already present) for async runtime

## Architecture

### The agent is a long-lived async task

Spawned once when the session starts. It owns the session as a stack local and runs:

```rust
loop {
    let cmd = inbox.recv().await;     // blocked here when idle
    match cmd {
        Enqueue(msg)  => session.queue.push(msg),
        Submit | (woken with a non-empty queue) => run_cycle(&mut session).await,
        Cancel        => { /* only meaningful mid-cycle; see Cancellation */ }
    }
}
```

The task outlives every input, so there's no per-input task and no question of where history lives between inputs — it's a local in a task that never returns. The agent-loop/session split from the UI spec still holds: this task *is* the agent loop, and the session shell wraps it. The session shell is the UI's business; this spec is everything inside the task.

### Async loop, not a sync-core state machine

The loop is a plain `async fn` that `.await`s the provider. The sync-core version exists to buy testability and mid-flight inspectability, but the cycle is genuinely sequential async work — call the model, stream the response — which the provider client wants to be `.await`ed. A sync state machine here fights the grain.

Testability is kept a different way: the pure decisions stay pure functions you test directly — assembling the request message list from the log, truncating an interrupted entry. The thin async loop that wires them together gets an integration test with a fake `Provider`.

### The session is the source of truth: log plus queue

```rust
struct Session {
    log: Vec<Entry>,           // ordered: user, assistant
    queue: Vec<UserMessage>,   // user messages not yet submitted to the model
    settings: CallSettings,   // current model + effort; mutated by the picker command
}
```

The log is the conversation that happened. The queue is what the user has said while the agent was busy — already said, already part of the conversation, not a draft. The queue is the session's, not the UI's. A queued message isn't text waiting in the composer; hitting Enter sent it. The agent being mid-cycle doesn't un-send it.

So "what's queued" needs no separate queue object anywhere. It's session state the agent owns and the UI renders, same as the log.

### The seam: commands down, events up

The UI and the agent talk over two channels. Commands flow down into the agent's inbox; events flow up for the UI to render. Neither reaches into the other's state.

Commands down (UI → agent):

```rust
enum Command {
    Enqueue(UserMessage),   // append to session.queue; wake the loop
    Cancel,                 // abort the in-flight call; submit the queue
    // Approve(ApprovalId, Decision) is stubbed for v2
}
```

Events up (agent → UI):

```rust
enum AgentEvent {
    SessionSnapshot(Session),        // the full session state (sent on every change)
    // ApprovalRequest is stubbed for v2
    Error(AgentError),               // something went wrong
}
```

The UI receives `SessionSnapshot` on every state change and updates its local `latest_session`. The UI renders from `latest_session` on its 60Hz tick. The UI tracks `committed_count` to know which entries have been committed to scrollback.

**Note:** The UI does not need to receive a snapshot on every tick. The agent sends a snapshot only when the state changes. The UI renders at 60Hz, reading the latest snapshot.

### The UI's turn state

The UI's turn state is a render projection derived from the session snapshot:

```rust
enum UiTurn {
    Idle,
    InFlight,                            // a cycle is running
    // AwaitingApproval is stubbed for v2
}
```

The UI derives `UiTurn` from the session state:
- `Idle` — the session has no in-flight entries
- `InFlight` — the last entry is incomplete (assistant is streaming)

### One model call drains the whole queue

When the loop submits, it takes everything in the queue and builds one request with all of it appended to the log. One call, not one call per queued message.

Messages sitting in the queue together are context for each other — three things I fired off while the agent worked were assembled as a batch, and the model should see them together. Submitting them one-per-call means the model answers the first without having seen the second. One call also makes cancel's semantics clean: cancel flushes the queue into *the next call*, and "the next call" is a single well-defined thing rather than the first of N the loop would otherwise grind through.

### Cancel keeps the truncated, marked partial

Cancel aborts the in-flight model call and triggers submission of the queue. The question cancel raises: what happens to the partial response the model already streamed?

We keep it, marked interrupted. The reason is a hard constraint from the UI spec: those streamed tokens were already committed to the terminal's scrollback, and *scrollback can't be retracted*. Drop the partial from the log and the log permanently disagrees with what's on the user's screen. So the partial stays — and it's better context anyway: the model seeing "I was partway through X when the user cut in with Y" beats pretending X never happened.

"Marked interrupted" matters because a bare truncated assistant message can be malformed in ways the API rejects. So cancel doesn't just drop the task. It closes the in-flight entry cleanly: keep the text that streamed, set `status = EntryStatus::Interrupted`, emit `AgentEvent::SessionSnapshot` so the UI can show the cut. The truncation path is small but easy to get subtly wrong, and it's the part of this spec most likely to produce a 400 from the provider. It deserves its own tests early.

### Entry is our own type, converted at the call site

The log is `Vec<Entry>` where `Entry` is ours, not async-openai's `ChatCompletionRequestMessage`. We convert to the wire type when we build a request.

The cheap option is to make the log `Vec<ChatCompletionRequestMessage>` directly — no conversion, always valid by construction. We don't, for three reasons:
1. The interrupted flag from cancel has nowhere to live on the wire type, which models a valid API message, not our session semantics.
2. The queue isn't an API concept at all.
3. Binding the whole log to one crate's request types is exactly what we'd tear out the day we point the provider at a non-OpenAI endpoint.

`Entry` carries what the session needs — who spoke, the content, the interrupted flag, whatever metadata we want for export — and the conversion to the wire format is a function inside the provider impl.

### Provider trait: our types in, our types out

The wire format lives behind a `Provider` trait. The trait takes our types and returns our types; mapping to and from async-openai's request and stream types happens inside the impl and nowhere else.

```rust
trait Provider {
    fn stream(&self, log: &[Entry], settings: &CallSettings)
        -> impl Stream<Item = ProviderEvent> + Send;
}

enum ProviderEvent {
    TextDelta(String),
    // ToolCallStarted, ToolCallArgsDelta, ToolCallComplete are stubbed for v2
    Done { stop_reason: StopReason },
    Error(ProviderError),
}
```

The trait only earns its place if the second provider can satisfy it *without changing it*. A trait that returned async-openai's chunk type would fail that on day one — Anthropic can't return OpenAI's chunk. Returning a normalised `ProviderEvent` passes: every major provider's stream folds into the same events, and the loop consumes events without knowing which provider produced them.

The two fields most likely to be wrong:
- `StopReason` (providers disagree on the taxonomy — length, content filter, end turn), so keep it small and lossy and widen it when a second provider shows what's missing.

One technical note for the build: `impl Stream` in trait return position needs RPITIT (stable) or a boxed `Pin<Box<dyn Stream>>`. Decide deliberately — RPITIT is cleaner, boxing is more flexible if impls need heterogeneous stream types in a collection. RPITIT is the default unless something forces boxing.

## Data Flow

```
   UI                          agent task (owns Session)              Provider impl
   |                                  |                                    |
   |-- Command::Enqueue(msg) -------->| session.queue.push(msg)            |
   |                                  | wake; run_cycle:                   |
   |                                  |   build request from log+queue --->| map Entry -> wire
   |                                  |                                    | call async-openai
   |<-- AgentEvent::SessionSnapshot -| after state change                 |
   |   (UI renders on tick)         |                                    |
   |                                  | stream events:                     |
   |                                  |   ProviderEvent::TextDelta         |
   |                                  |   session.log.push(entry)          |
   |                                  |   send snapshot                    |
    |                                  | on ProviderEvent::Done:            |
    |                                  |   set status=Finalized, send snap  |
    |                                  |   drain queue or idle              |
```

One cycle, end to end:

1. UI sends `Command::Enqueue(msg)`. Loop pushes to `session.queue`, wakes.
2. Loop drains the queue into the log, builds a request from the whole log via the provider, calls `provider.stream(...)`.
3. As `ProviderEvent`s arrive, the loop appends to the in-flight entry and sends `SessionSnapshot` to the UI.
4. `Done`. Loop finalises the assistant entry, sends `SessionSnapshot`. If the queue gained messages while the cycle ran, drain and go again; else block on the inbox.

## Approval (Stubbed for v2)

The approval mechanism is stubbed for v2. In v1, there are no tool calls, so there are no approval requests. The loop never emits `AgentEvent::ApprovalRequest` and the UI never sends `Command::Approve`.

For v2, the design is: the loop checks an approval policy on each proposed tool call. When a tool needs approval, the loop emits `AgentEvent::ApprovalRequest`, suspends the cycle, and waits for `Command::Approve`. The UI renders from `UiTurn::AwaitingApproval`, routes y/n, and sends `Command::Approve(id, decision)`. The loop matches the id and resumes; stale answers are dropped.

## Subagents (Stubbed for v2)

Subagents are a tool call whose `run` body constructs a fresh `Session`, drives the same loop to completion, and returns the final assistant text as the tool result. The parent feeds that result back to the model like any other tool output.

This reuses everything: no new command, no new event, no subagent state, no approval bubbling, no subtree cancellation. The long-lived-task property belongs to the *root*, not the loop — a subagent is the same loop run as an ephemeral instance with its own session, opaque while it runs (spawn, wait, return one result).

In v1, subagents are out of scope. The loop handles text-only responses. The subagent mechanism is stubbed for v2, when tools are introduced.

## Config

A TOML file read once at startup into a struct handed to the agent at construction. Static config: which provider, API key and endpoint, default model. The provider trait makes "which provider" trivial — it's which impl you construct from the config.

Don't build env/flag layering yet. One TOML file plus hardcoded defaults is v1; layering arrives when there's a second environment to run in.

Live config — the model and reasoning effort the UI's picker changes mid-session — is *not* config. It's session state. The picker is another command that mutates the session; the per-call `CallSettings` the loop hands the provider comes off the session, not off the startup struct. "We switched to a bigger model at message 12" belongs in the session for export, for understanding why a later response differs, and so the agent knows its own capability changed. Putting it in a config object would split the truth — conversation in the session, the model that produced it somewhere else.

## Session and Type Shape

```rust
struct Session {
    log: Vec<Entry>,
    queue: Vec<UserMessage>,
    settings: CallSettings,
}

struct Entry {
    id: EntryId,
    role: Role,                // User | Assistant | Tool
    content: EntryContent,     // text (tool calls stubbed for v2)
    status: EntryStatus,       // Streaming | Finalized | Interrupted
}

enum EntryContent {
    Text(String),
    // ToolCall and ToolResult are stubbed for v2
}

enum EntryStatus {
    Streaming,    // entry is being built, text is growing
    Finalized,    // complete, ready for scrollback
    Interrupted,  // partial, kept but marked as cut
}

struct CallSettings {
    model: String,
    effort: Effort,
}

struct UserMessage {
    content: String,
}

enum AgentEvent {
    SessionSnapshot(Session),
    // ApprovalRequest is stubbed for v2
    Error(AgentError),
}

enum Command {
    Enqueue(UserMessage),
    Cancel,
    // Approve is stubbed for v2
}
```

`Entry` is provider-independent — it's the abstraction the provider trait converts at the edge. The log is the only persistent record (the UI holds no history); the session is what `/export` and on-disk save read.

## Tool Interface (Stubbed for v2)

The tool interface is a stub for v2. The actual tools are a later spec.

```rust
// Stubbed for v2
trait Tool {
    fn name(&self) -> &str;
    fn schema(&self) -> serde_json::Value;
    async fn run(&self, args: serde_json::Value) -> ToolOutput;
}
```

In v1, the loop handles text-only responses. The `Tool` trait is not used. The `ToolOutput` type is not used.

## Testing

The pure functions get unit tests with no runtime and no mock provider:
- request assembly from a log
- interrupted-entry truncation (the partial is kept and marked)

The loop gets an integration test against a fake `Provider` that emits scripted `ProviderEvent`s: a plain text turn, a turn cancelled mid-stream (assert the partial is kept and marked), a turn with messages enqueued mid-cycle (assert they're folded at the cycle boundary, not mid-flight).

## Open Questions (Deferred, Not Structural)

These don't move anything above; resolve them during build.

- Folding queued messages: v1 folds at the cycle boundary (finish the current cycle, then drain the queue into the next). Mid-cycle injection is the better product but needs the cycle to define safe injection points. Defer to v2; it's a design, not a flag.
- When several messages are queued at a boundary, are they distinct user entries or one merged entry? Lean: distinct, since they were sent distinctly and merging loses information. The model still sees them in one call (one request, several user messages), so this is about log shape, not call count.
- `StopReason` taxonomy: start minimal (end turn, length, other), widen when the second provider arrives.
- `impl Stream` vs boxed stream in the `Provider` trait: RPITIT by default; box only if impls need to live in a heterogeneous collection.
- Context-window management: when the log outgrows the model's window, we summarise or drop. The policy is a later spec; the loop needs a hook before the request is built, but the strategy isn't v1.
- Session snapshot size: start with full session snapshots. Optimize later if profiling shows it matters (e.g., send only changed entries).
- Session snapshot rate: start with send on every state change. Optimize later if needed (e.g., rate-limit to 60Hz).

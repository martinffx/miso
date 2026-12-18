# Claude Agent Provider

## Problem

- A Claude plan cannot be used in Miso. Claude models are reachable only through OpenRouter, billed per token.
- For: Miso users who already have Claude Code installed and logged in.

## Decisions

| Topic | Decision |
|---|---|
| Loop | Miso owns the Agent loop, tools, permissions, Session Log, compaction and subagents. Claude Code only makes model calls |
| Transport | Own Rust crate in this repo, porting the needed subset of Anthropic's MIT-licensed `claude-agent-sdk-python`. No Node, no community crate |
| State | One live `claude` process per Session, in memory. Rebuilt from Miso's history when it does not match |
| Prompt | Claude Code's prompt plus Miso's. `claude_code_prompt = false` replaces Claude Code's prompt with Miso's. Default `true` |
| Models | Fixed aliases: `opus`, `sonnet`, `haiku`, `fable`. Effort low, medium, high |
| Environment | `claude` runs with the Session's Client Environment, minus `CLAUDECODE`, `CLAUDE_CODE_SIMPLE`, `MCP_TOOL_TIMEOUT`, `CLAUDE_CODE_EFFORT_LEVEL` and `CLAUDE_AGENT_SDK_MCP_NO_PREFIX`, plus the isolation variables in `spike.md`, among them `CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK`. An exported `ANTHROPIC_API_KEY` is kept and treated as intentional |
| Release | In public binaries |

## Scope

**In:** root Sessions, subagents, Auto Approval reviews, `/model` and `/provider`, token counts, clear errors for missing, old or logged-out `claude`.

**Out:** account rotation, custom gateway settings, Claude's web search, `xhigh`/`max` effort, cost display, context window percentage, resuming Claude Code sessions, Windows, publishing the crate.

## User stories

- **US-1 (must)** As a Claude plan user, I pick `claude-agent/opus` and chat. Given `claude` is installed and logged in, when I send a message, then text and reasoning stream as with other providers.
- **US-2 (must)** Miso's tools and rules apply. Given Claude calls `shell`, when approval is needed, then Miso's Prompt appears, nothing runs before I approve, and Claude continues with the result, however long I take.
- **US-3 (must)** I can switch providers mid-session. Given turns made on OpenAI, when I switch to Claude, then Claude sees them.
- **US-4 (must)** Cancel stops the call. Given Claude is streaming, when I cancel, then output stops and my next message works.
- **US-5 (must)** Setup problems are explained. Missing: install Claude Code. Logged out: run `claude auth login`. Too old: run `claude update`.
- **US-6 (should)** Subagents and Auto Approval reviews work on `claude-agent` without disturbing the root Session.
- **US-7 (should)** I can drop Claude Code's prompt with `claude_code_prompt = false`.

## Constraints

- **Assumption, accepted by the maintainer:** running the user's own logged-in `claude` from a distributed tool is within the terms, as opencode and T3 Code ship it. Anthropic's pages do not say so explicitly.
- Run the unmodified `claude` the user installed. Never read, store or offer a Claude login.
- Do not override Claude Code's client label (`CLAUDE_CODE_ENTRYPOINT`). opencode does, and its comment ties the label to how fast plan limits are used.
- Always append a line saying Claude is running in Miso through Claude Code.
- The protocol is not documented by Anthropic, only published as SDK source. It can change.
- Prompts go to `claude` over stdin, never as process arguments, where `ps` would show them.

## Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Provider seam | `trait Provider`, `src/provider/trait_def.rs` | modify | US-1, US-6 |
| Provider choice and lazy build | `ActiveProvider`, `ProviderPool`, `src/provider/factory.rs` | modify | US-1 |
| Profiles, models, config | `ProviderKind`, `models_for_provider`, `src/config.rs` | modify | US-1, US-7 |
| Setup status | `credential_status`, `ResolvedAuth`, `src/auth.rs` | modify | US-5 |
| History for the model | `PromptProjection`, `src/agent/projection.rs` | reuse | US-3 |
| Tool calls, approvals, limits | `ToolCallAssembly`, `provider_call.rs` | reuse | US-2 |
| Child process groups | `process-wrap` dependency | reuse | US-4 |
| Talking to `claude` | none | new: `crates/claude-agent` | US-1, US-2 |
| Live processes and history match | none | new: `src/provider/claude_agent*` | US-2, US-3 |

Facts that shape the design:
- Claude Code cannot be given earlier assistant or tool messages. opencode sends them as tagged text; so will Miso.
- A Provider Call ends at `Done`, also when it asks for tools. The next call carries the whole projection with the settled results.
- Cancelling drops the stream. The provider gets no other signal.
- Auto Approval reviews call `stream` with the **root's** `session_id`, so the id alone cannot select a process.
- A Session can close, or be replaced by `/clear`, while a tool call waits. The provider is not told today.
- A message queued while tools run reaches the provider together with the tool results.
- The projection also holds calls Claude never made: `@file`, skills and `!cmd`.
- Providers are process-wide in the Daemon, which keeps the environment of whichever Client started it. Each Session has its own Workspace Root and Client Environment. `stream` carries neither today, and Claude Code's prompt reports its working directory.

## Architecture

```
Agent loop ── trait Provider ── ClaudeAgentProvider ── crates/claude-agent ── `claude`
 (tools, approvals)              processes, history       process, JSON lines
                                 match, event mapping     tool hand-off
```

### `crates/claude-agent` (knows nothing about Miso)

Job: run one `claude` conversation and expose it as messages and tool calls.

- `start(options)`: finds `claude` on the given environment's `PATH`, spawns it in stream-json mode in the given directory, performs `initialize`, checks the minimum version and login. The variables above are removed.
- `send_user(text)`, which delivers text exactly as written, `answer_tool(id, output)`, `next()`.
- Serves one in-process MCP server, named by the caller (`miso` here), over the control channel: `initialize`, `tools/list`, `tools/call`. Calls are matched by their `claudecode/toolUseId`. A `tools/call` waits, without a timeout, until `answer_tool` supplies its result. Results may arrive before the call does, since Claude runs these calls one at a time.
- Wire input is parsed once into typed messages. Unknown message types are logged and skipped; unknown control requests get an error reply.
- Dropping it stops `claude` without blocking: SIGTERM, then a kill of the process group after a 3 s grace.

Not ported: hooks, permissions callbacks, sessions, resume, interrupt, live model change.

### `ClaudeAgentProvider` (`src/provider/claude_agent.rs`, `claude_agent/history.rs`, `claude_agent/events.rs`)

Holds live processes by Session id. For each call it picks one of:

| State | Action |
|---|---|
| Same launch settings, history matches, process waiting on tools | Answer the waiting calls from the projection |
| The same, with new user text as well | Queue the text, then answer the calls, so one reply covers both |
| Same launch settings, history matches, process idle | Send only the new user text |
| Anything else | Start a new process and replay the history as text |

- **Launch settings** are model, effort, directory, environment, system prompt and tool definitions. Changing any of them, including switching between `plan` and `code`, starts a new process.
- **History match** compares what the process has seen with the projection. Reasoning is dropped and neighbouring assistant text joined. Tool calls are matched by id and name, with arguments compared as JSON and none equal to `{}`. When unsure, it does not match.
- **Calls Claude did not make** (`@file`, skills, `!cmd`) are passed on as tagged text. Delegated results count as user text.
- **Closing a process is always safe**, because Miso's Session can rebuild it. That one rule covers restarts, cancel, errors, provider switches and compaction.
- **Cancel** stops the process; the next message replays history. This avoids porting interrupt-and-drain. A stream dropped after `Done` is not a cancel.
- **Lifetime:** closed when the Session ends and after 5 idle minutes, never while waiting on tools.
- **Reviews** use a throwaway process and never touch the live one.

**Replay format:** one user message holding a marked history block with role tags and JSON for tool calls and results, followed by the new user text. The runtime checklist is included with each replay and each new user message.

**Isolation:** no built-in tools, settings, hooks, skills, `CLAUDE.md`, auto memory, other MCP servers, auto-compaction or saved transcripts.

### Trait change

`stream(session_id, ..)` becomes `stream(&CallScope, ..)`, and `end_session(session_id)` is added:

```rust
pub struct CallScope {
    pub session_id: Uuid,
    pub workspace_root: PathBuf,
    pub env: ClientEnv,
    pub purpose: CallPurpose, // Conversation | Review
}
```

OpenAI and OpenRouter read only `session_id`. `end_session` does nothing by default; the Agent loop calls it when it exits and on `/clear`, for roots and subagents. This touches each `Provider` impl and about 40 test fakes mechanically.

### Event mapping

| Claude stream | `ProviderEvent` |
|---|---|
| text delta | `TextDelta` |
| thinking start, delta, stop | `ReasoningStarted`, `ReasoningSummaryDelta`, `ReasoningDone` (no encrypted content) |
| tool use start, JSON delta, block stop | `ToolCallStarted`, `ToolCallArgumentsDelta`, `ToolCallArgumentsDone`, with the `mcp__miso__` prefix removed; a tool use without the prefix gives nothing |
| message usage | `Usage`; `input` includes cache reads and writes, `cached` is cache reads, `billed` is `None` |
| message stop after calls to Miso's tools, or the turn result that answers the text the call sent | `Done` |
| error result, login or limit failure, process exit | `Error`, keeping Claude Code's message |

### Modules that grow

| Module | Gains |
|---|---|
| `src/config.rs` | `ClaudeAgent` kind, four aliases, `claude_code_prompt` |
| `src/auth.rs` | credential status for `claude-agent`: looks for `claude` on the Daemon's `PATH` as a best guess, with no process or network, and never blocks choosing it. The real lookup happens at launch. `miso auth logout claude-agent` points to `claude auth logout` |
| `src/provider/factory.rs` | one variant and its arms; the pool is given `claude_code_prompt`, since it builds from `Config::default()` today |
| `src/model_catalog.rs` | an arm returning no price or window |
| `src/agent/agent_loop.rs` | `end_session` calls and the call scope |

`claude_code_prompt` lives only in `miso.toml` and applies when the Daemon next starts. It is not in `/config`.

### Build and release

Workspace with `crates/claude-agent`, `publish = false`. `make lint`, `make test` and `scripts/check-file-size.sh` cover the workspace. Releases build only `miso`. Keep Anthropic's MIT notice with the ported code.

### Documents changed during implementation

- New ADR: the Claude provider keeps a live process as a cache, amending ADR-0010. Miso's Session stays the only source of truth, and nothing depends on the process surviving.
- `src/provider/CONTEXT.md`: `claude-agent` as a Provider Profile, plus **Claude Process** and **History Replay**. Miso's **Agent** keeps its meaning.
- README and `docs/usage.md`: setup, `claude_code_prompt`, and that an exported `ANTHROPIC_API_KEY` takes priority over the plan and is billed per token.

## API and data model

No Protocol or Session Log format changes beyond the new provider name. An older Miso cannot open Sessions that name `claude-agent`.

## First step: spike, on the maintainer's plan

Throwaway code, run as the Daemon would run `claude`: detached, from `/`, with no terminal. It uses some plan allowance. Nothing else starts until every gate check passes; if one fails, revisit this design.

**Gate**

1. A tool call waits 15 minutes, then completes.
2. The plan login is used, with Claude Code's prompt and with only Miso's: a subscription is reported and the API key source is `none`.
3. After a replay, Claude repeats a marker found only in an old tool result.
4. Text sent while tools wait is answered in the same reply.
5. `claude` exits when its parent is killed while a tool call waits.

**Record**

- Two tool calls in one reply each get the right result by `claudecode/toolUseId`. opencode's recordings already show this.
- User text starting with `/` or `@` arrives unchanged.
- Reasoning is visible, and a 50 KB tool result arrives whole.
- Start-up time, against the 30-second limit for Auto Approval reviews.
- The exact isolation flags and the minimum version.

Results go in `spike.md` beside this file.

## Testing

- **Crate:** recorded sessions (opencode's MIT-licensed ones plus scrubbed ones from the spike) and a fake `claude`. Assert messages, tool hand-off, unknown messages, early exit, and that no prompt text appears in process arguments.
- **History:** projections of real Sessions, not hand-built input, since a match that always fails would silently resend the conversation every time.
- **Provider:** a fake `claude` executable. Assert emitted `ProviderEvent`s and what the fake received, for each row of the state table, cancel, reviews, Session end and idle close.
- **Agent loop:** one test with an approval between two calls, proving the second does not rebuild.
- **By hand:** US-1 to US-7 on a real login, then `make lint` and `make test`.

## Trade-offs

- **Versus the official SDK in a sidecar:** one binary and no Node, but Miso must follow protocol changes itself.
- **Versus a community crate:** the most used one has had no commits since February and has open reports of stream hangs.
- **Versus saved Claude sessions, as in opencode:** far less code, but tool history becomes text after a restart, cancel, or mode or model change.
- **Replay costs plan allowance:** each one resends the history and probably loses the prompt cache. If cancel or mode switches prove expensive, add interrupt and live model change later.

Estimated size: 1,000 to 1,200 lines of code plus similar tests, not counting the mechanical trait change.

## Open questions

None block implementation. The spike settles the exact flags and the minimum version.

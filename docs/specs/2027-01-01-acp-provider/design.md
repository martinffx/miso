# ACP provider

Issue `miso-bkcx` · Design approved 2027-01-01

## Problem

A developer can have permission to use a signed-in coding agent at work while their organisation disables API keys and third-party sign-in. Miso currently offers HTTP providers and a dedicated Claude Code integration. Its `miso acp` command lets an editor drive Miso. To drive another agent from Miso, the Daemon needs the client side of the Agent Client Protocol (ACP).

## Scope

One ACP client runs Codex through `codex-acp`, Antigravity through `agy acp` and Cursor through `cursor-agent acp`. Each can run as Main or a Subagent. Main can delegate to native and external Subagents where the agent accepts a client-supplied MCP server. The first release covers streaming, permissions, cancellation, conversation recovery and asynchronous delegation.

The user installs and signs into each CLI. Changes to `claude-agent`, automatic installation and updates, credential management, vendor-specific extensions, cross-runtime history migration and exporting the whole tool registry are outside this work.

## User stories

All five stories are required for the release.

1. **Run an external Main.** Given a configured, authenticated CLI, when I select its Model ID and send a prompt, I see the reply as it streams, including reasoning and tool activity when reported. If login fails, Miso identifies the CLI that needs attention.
2. **Delegate to an external Subagent.** Given a native or ACP Main and an Agent Definition pinned to an ACP profile, starting an Assignment returns an agent ID as soon as the child starts. I can inspect, message and stop it. A completed Assignment reaches Main once.
3. **Delegate from an external Main.** Given a Main that accepts Miso's MCP server, it can start concurrent Assignments and keep working. An idle Main wakes for results. A busy Main gets them after its turn. A Subagent receives no Miso delegation tool.
4. **Keep the account under the CLI's control.** The CLI authenticates and runs its native tools. Miso displays who controls execution, forwards permission requests and rejects an unenforceable restriction before work begins. If access is blocked, the request stops.
5. **Reopen a Session.** After a restart I can inspect the transcript and Assignment history. When the CLI can reopen the same conversation I can continue it. When recovery is uncertain I see the interruption and can decide what to submit next.

## Constraints

Use the agent's documented interfaces and preserve its instructions, native tools, context management, sandbox and agent loop. Miso sends tasks and follow-ups. The external agent decides which model calls and tools to run and when its turn ends. Miso never uses the CLI as a raw inference backend, reads or copies subscription tokens, impersonates another client or retries through another login to get around a refusal. Workspace and account policies still apply.

Only user configuration may define executable commands. Launch the configured program directly with separate arguments in the Session's workspace. Agent Definitions can select a configured profile. A repository cannot supply the executable through an Agent Definition.

## Context and research

Paths in the table are relative to `crates/`.

| Concern | Existing solution | Decision | Current requirement |
| --- | --- | --- | --- |
| Provider selection | `core/src/config/provider_kind.rs` and `core/src/definitions.rs` resolve profiles and Model IDs | modify | Select an ACP agent for either role |
| Runtime construction | `daemon/server/src/factory.rs` constructs model providers | modify | Choose the Session runtime before the first prompt |
| Agent loop | `agent/loop/src/agent_loop.rs` projects history and executes model tool calls | modify | Dispatch external Sessions while retaining native behaviour |
| External process | `daemon/acp` serves editors using the Rust ACP SDK | new | Drive an agent over stdio in `provider/acp` using the same SDK |
| Child lifecycle | `agent/loop/src/subagents/launch.rs` starts and reopens child Sessions | modify | Run either runtime for an Assignment |
| Result delivery | `agent/loop/src/agent_loop/root_subagents.rs` records outcomes and wakes Main | reuse | Keep concurrent Assignments, durable results and cancellation ordering |
| Delegation commands | `agent/loop/src/tools/subagent.rs` checks permissions and handles start, message and stop | reuse | Preserve Miso's permissions and receipts |
| MCP exposure | `agent/tools` connects to configured MCP servers as a client | new | Let an external Main invoke the delegation tool over MCP |
| Persistence | `core/src/types/event.rs` and `agent/session/src/session_store/log.rs` fold Session Events | modify | Recover external conversation identity and retain the transcript |
| Presentation | The existing Feed supplies Session changes to Clients | modify | Display streamed activity, approval requests and the execution policy owner |

Claude Code keeps a process as a disposable cache and can reconstruct its conversation from Miso's history. An ACP agent may retain context that Miso never sees. Replaying a transcript into a fresh process could repeat a completed operation. [ADR-0019](../../adr/0019-claude-process-as-a-cache.md)

T3 Code launches Antigravity over ACP and targets a provider when delegating a task. Its Codex integration uses the native app-server. Miso uses the ACP adapter for Codex to share one protocol across all three profiles. See the sibling T3 Code checkout at revision `11367034`, particularly `apps/server/src/provider/antigravityAuthSupport.ts`, `apps/server/src/mcp/OrchestratorMcpService.ts` and `apps/server/src/provider/codexLaunchArgs.ts`.

## Architecture

The Daemon resolves the Provider Profile for a root or child. The Agent selects a runtime at Session startup. The native runtime runs the existing model-call loop. The ACP runtime gives a whole prompt to the external process. Each runtime publishes through the same Live Session so attached Clients share progress, approvals and cancellation.

| Module | Responsibility added | Test through |
| --- | --- | --- |
| `miso-core` | Parse ACP profiles and represent the runtime binding and capabilities | Config load and Session Event folding |
| `miso-daemon` | Build the selected runtime from trusted config and the launch environment | Start and attach through the Daemon |
| `miso-provider-acp` | Own process I/O, negotiate capabilities and translate wire messages | A scripted stdio agent |
| `miso-agent` | Route prompts, approvals, cancellation and child results to the active runtime | Commands and published Session changes |
| `miso-tools` | Serve the session-scoped delegation tool to Main | MCP requests and observed Assignment outcomes |
| `miso-session` | Store the external binding and recover interrupted work | Write and reopen a Session Log |
| Miso UI | Show available choices, policy ownership and pending permissions | User input and rendered frames |

Keep ACP SDK types inside `miso-provider-acp`. Parse untrusted process output there, validate session and request identity, and translate each update once. The Agent owns Session transitions. The Daemon owns construction and the UI presents the published state. The existing editor-facing `miso acp` keeps its role. [ADR-0025](../../adr/0025-workspace-crates.md)

### Delegation and cancellation

When a Main agent supports client-supplied MCP servers, attach a server scoped to its Session. Expose only `subagent` with the same Agent Definitions, argument checks and Miso permissions as the native tool. Bind calls to the originating Main and its children. Close access when the Session closes. If the agent cannot use this server, show delegation as unavailable.

The Coordinator starts a child and returns its ID immediately. The parent can continue working while the child runs. Miso records each Delegated Result by child Session ID and Assignment number. When Main becomes idle, send pending results as attributed input data in Session order through the next ACP prompt. Keep one prompt active at a time. A completed child can wake an idle Main. A stop takes precedence over that wake. Keep the recorded result visible even when delivery is interrupted. [ADR-0020](../../adr/0020-lasting-subagents.md)

The external agent enforces its native tool policies. Show its permission requests with its identity and offered choices, and return the user's decision to the originating request. Miso gates the delegation tool and other Miso actions. Miso's sandbox covers only operations Miso executes. Fail explicitly when an Agent Definition requires restrictions the external runtime cannot enforce. [ADR-0023](../../adr/0023-permissions-decide-the-sandbox-contains.md)

## API design

### Provider Profiles

```toml
model = "codex/default"

[providers.codex]
type = "acp"
command = "codex-acp"

[providers.antigravity]
type = "acp"
command = "agy"
args = ["acp"]

[providers.cursor]
type = "acp"
command = "cursor-agent"
args = ["acp"]
```

The `default` model leaves the model choice to the CLI. Show advertised models when the agent supplies them. A named model requires a supported selection mechanism. Explain missing executables, rejected model selections and authentication failures at the point of use. Existing HTTP definitions keep their current syntax.

An Agent Definition can pin the same Model ID as Main.

```markdown
---
name: researcher
description: Research technical questions
model: antigravity/default
---

Investigate the assigned question and report your findings.
```

### Runtime operations

| Operation | Contract |
| --- | --- |
| Start | Launch the configured executable, initialize ACP, check capabilities and create a conversation in the workspace. Record its ID before prompting. |
| Prompt | Submit the user's message or Assignment and stream available text, reasoning and tool updates. End the turn on the agent's final response or an explicit failure. |
| Respond | Resolve a pending native permission request once. Reject stale replies. |
| Cancel | Interrupt active work and prevent queued results from reviving a stopped turn. Resolve outstanding permission requests safely. |
| Resume | Reopen the recorded conversation using a supported native operation. Show a recovery error if unavailable. |
| Close | Revoke delegation access, settle pending requests and reap the process. |

MCP `start` takes an agent, description and prompt and returns an agent ID and definition. `message` takes an agent ID and prompt. It steers a capable running child or queues the message at a safe boundary, and opens another Assignment on an idle child. `stop` takes an agent ID and returns the existing stop status. Report unsupported capabilities and process exits to the caller. A malformed response fails the affected operation without executing any reported native tool locally.

## Data model

Resolve a Provider Profile through `ProviderKind::resolve`. `ProviderKind::Acp` supplies the agent command and argument vector. HTTP and Claude Agent profiles use the native loop. Bind the Session durably to `SessionRuntime::Native` or `SessionRuntime::Acp { provider, session_id }`. The external conversation ID is opaque. Existing logs without a binding load as native. Miso stores transcript items, delegation history and the binding. Credentials stay with the agent.

An established Session keeps its runtime. Native model switching continues as today. Switching models in an ACP Session requires support from the same agent. Changing ACP providers or moving between native and ACP starts a new Session.

On restart, reopen the recorded conversation when supported. Keep replayed history separate from fresh output. If a conversation expired, the CLI lacks resume or an interrupted prompt's outcome is unknown, retain the transcript and show the interruption. Never automatically resend an uncertain prompt, Assignment or Delegated Result. [Restart continuation](../2026-12-30-restart-continuation/design.md)

## Trade-offs

A shared ACP client gives all three agents the same Session controls. Codex requires an extra adapter and vendor-specific features may be unavailable. A direct app-server client would add another protocol. Reusing the model-call interface would require Miso to reconstruct context and manage execution that belongs to the external agent.

Asynchronous delivery lets Main keep working and lets several children run at once. A blocking MCP call would simplify delivery but could time out during a long Assignment. The asynchronous design requires explicit handling of late results and interrupted delivery.

The runtime binding limits provider switching and preserves the agent's own conversation. Each CLI controls authentication, account access and execution within its own process. An existing login alone cannot establish that an organisation permits a particular client.

## Verification

Exercise Main first with a scripted ACP process, then add streaming, permissions, cancellation and recovery checks. Run ACP children under native Main, then drive native and ACP children through the MCP server with an ACP Main.

- Load the three profiles, a legacy HTTP profile and an Agent Definition. Reject project-supplied executable definitions and unsupported restrictions.
- Stream text, reasoning and tool updates. Exercise missing capabilities, denied permissions, protocol errors, process death and cancellation during approval.
- Run concurrent children. Deliver results to idle and busy parents, race stop against completion and reject a child reaching another Session's delegation server.
- Round-trip legacy and ACP logs. Resume the same conversation, handle an expired ID, and verify that a crash during delivery never repeats uncertain work.
- Run `make lint` and `make test`. Verify each target CLI against an authorised installation before documenting its supported features. Record the version and observed support for model selection, streaming, approval, cancellation, resume and delegation.

## Open questions

The design decisions are settled. The compatibility checks establish which optional operations each installed agent exposes. [Antigravity ACP documentation](https://antigravity.google/docs/ide/extensions/acp/) · [Antigravity usage guidance](https://antigravity.google/docs/faq/) · [Codex ACP adapter](https://github.com/agentclientprotocol/codex-acp)

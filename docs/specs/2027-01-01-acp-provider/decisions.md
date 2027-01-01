# Unattended Decisions

## T1: configuration edits also need to reject ACP Decision Models

- **Answer:** Extend T1 to change `crates/core/src/config/edit.rs`. Loading and saving a Decision Model now share the native provider check.
- **Why:** The planned reuse of `save` allowed an ACP Decision Model when the existing file failed to load. A regression test reproduced the write and now verifies the file stays intact. The save path checks the running Provider Table even when disk profiles differ.
- **Source:** `feat/acp-provider`, batch 1, T1 implementation.

## T2: keep the 0.2.0 protocol floor

- **Answer:** Keep the workspace, lockfile and protocol minimum at 0.2.0. Recheck released tags before publication.
- **Why:** Only v0.1.0 has shipped. ADR-0006 assigns these incompatibilities to the next release, already 0.2.0. Its floor comment records the new runtime data and CLI-managed credentials.
- **Source:** `feat/acp-provider`, batch 1, T2 version check.

## T2: enforce the binding at Session boundaries and carry negotiated capabilities to Clients

- **Answer:** Include the Session validation error and the exhaustive Session initializer in `types/tests/session_basics.rs`. Check an explicit stored root or child model against its ACP profile at snapshot load and after folding a batch. T4 and T7 must branch on the binding before replacing settings or saving a model.
- **Why:** A missing legacy model remains readable. A conflicting saved provider could open the wrong conversation. Adding a durable field also requires the test initializer to name it.
- **Source:** `feat/acp-provider`, batch 1, T2 validation and compiler error E0063.

## T2: publish capabilities on both root and child feeds

- **Answer:** Include the Protocol encoder and both exhaustive child announcement matches in the Client and UI Store. T9 must also update `crates/agent/session/src/live_session/attach.rs` and `crates/daemon/server/src/server/follow.rs` and test late child attachment.
- **Why:** Snapshots reconstruct live values through the encoder. Child feeds attached with `Some(0)` also need the negotiated capabilities after log catch-up.
- **Source:** `feat/acp-provider`, batch 1, T2 Feed inspection.

## T4–T14 scope for required contract changes

- **Answer** Extend a task only to the exact callers, implementations, module declarations, exhaustive matches, serialized representations, test fixtures and generated dependency entries required by its contract. Record the paths and evidence at each task. Send new behaviour outside the planned contract to another Resolver.
- **Why** The Agent needs an SDK-free prompt operation. T3 provided startup and close, while T4 owns the first prompt. The Daemon also needs a dependency on the adapter it constructs.
- **Source** Batch 1 Resolver, runtime seam review against the design and T4–T6 file lists.

## T4 prompt dispatch and startup

- **Answer** Extend `crates/core/src/acp.rs` and `crates/provider/acp/src/lib.rs` with the prompt operation. Update `Cargo.lock` with the Daemon's dependency on the ACP adapter. Add `crates/daemon/server/src/sessions/tests/acp.rs` for the registry's scripted transport tests. The parent test module already has 870 lines.
- **Why** The SDK stays in the adapter. The prompt test reads the Session Log when the external process receives its first request, checks a second Client's input and exercises a failed first write. The startup path holds a stored ACP Session for inspection until T8 can reopen its recorded conversation.
- **Source** Batch 1, T4 implementation and daemon Session tests.

## T5 external activity in the Feed and transcript

- **Answer** Use an External Activity Item for reports from the CLI. Keep SDK notifications in `crates/provider/acp/src/process.rs` and deliver bounded, ordered prompt updates through `crates/core/src/acp.rs`. The ACP response callback closes the active stream before processing later notifications. The scripted agent in `crates/provider/acp/tests/support/mod.rs` and `crates/daemon/server/src/sessions/tests/acp.rs` exercise that stream, reattachment and log replay.
- **Why** The Agent needs display data with a stable Item ID. In `crates/core/src/types/`, `assistant_turn.rs` owns the Item enum and settles open activity. The exhaustive matches in `assistant_deciders.rs`, `executing.rs`, `continuation.rs`, `tool_deciders.rs`, `crates/core/src/projection.rs` and `crates/agent/loop/src/agent_loop/resume.rs` keep those reports outside native scheduling and model input. `crates/agent/CONTEXT.md` defines the term.
- **Clients** The Transcript delegates Item rendering to `crates/ui/components/src/projection/item.rs`. Its frame test is in `tests/streaming_stability_and_card_rendering.rs` under that directory. The Client's `crates/daemon/client/src/follow/replicas.rs` excludes these reports from child announcements. `crates/daemon/client/src/protocol.rs` documents the new wire shapes. `crates/daemon/acp/src/sent.rs` and `crates/daemon/print/src/{answer,activity}.rs` need the new exhaustive arms to display activity separately from answers.
- **Fixtures** Exhaustive Item matches also occur in Core `types/test_support.rs` and `types/tests/reasoning_settling.rs`, Session Store `golden_tests.rs`, Agent Loop `chat_reasoning_tests.rs` and `tests/integration/{common/turn_views,steering/reasoning_items}.rs`, and editor ACP `sent/tests.rs` and `tests/real_loop.rs`. They continue to select the same kinds of Items and enforce their existing assertions.
- **Source** Batch 1, T5 compiler errors E0004 and E0050, Session Log and Client contract checks.

## Batch 1 build space

- **Answer** Clear this worktree's generated Cargo output and run the same checks with Kache, incremental compilation and debug symbols disabled for each build.
- **Why** The volume dropped to about 400 MiB free. Cleaning this worktree's target directory removed 11.2 GiB of generated files.
- **Source** Batch 1 validation and the disk space Resolver.

## T6 permissions and interruption

- **Answer** The Agent addresses a choice by Session and a fresh request ID. The SDK adapter binds each one-shot responder to that conversation and its original opaque options. After a stop it waits up to one second for the final reply before retiring the process. A CLI that acknowledges cancellation can accept a new prompt.
- **Startup** The Daemon has no Session ID for a Client to cancel while opening a new CLI. Treat losing the connection during negotiation as abandoning that Open. `crates/daemon/server/src/server.rs` watches for EOF and retains a queued call in order. `sessions.rs` carries the seat waiter's lifetime to the runtime negotiation. The script in `server/tests/acp.rs` disconnects before initialize returns, observes the child exit without a prompt and opens a fresh Session.
- **Wire** `crates/core/src/acp.rs` carries the prompt end, permission update, reply and cancellation across the SDK boundary. `types.rs` exports the request and its choices. In `crates/provider/acp/src/`, `process.rs` registers the SDK callback and `updates.rs` scopes responders to the active prompt. `tests/support/mod.rs` there and `crates/daemon/server/src/sessions/tests/acp.rs` supply the scripted CLI, two Clients, disconnects, withheld replies and late output.
- **Clients** In `crates/daemon/client/src/`, `protocol.rs` records peer compatibility and `protocol/encode.rs` reattaches outstanding requests. `follow/replicas.rs` and `crates/ui/store/src/agent/remote/children.rs` classify that Live Change separately from child announcements. In `crates/daemon/acp/src/`, `convert.rs` exports the wire conversion, `requests.rs` tracks editor tickets, `thread/editor.rs` routes the answer and `tests/approvals.rs` checks the choices at the editor. `crates/daemon/print/src/tests/unattended.rs` verifies that the Print Client withdraws even a permanent allow offer.
- **Source** Batch 2, T6 startup Resolver, protocol consumer checks and scripted tests.

## T7 model switches and CLI choices

- **Answer** The Server opens a fresh root with the exact Model ID when the runtime changes and reuses the Client handoff and per-connection reply cache. The existing Session keeps its runtime across reload. A same-profile switch waits for the CLI to confirm its selection. A session-only pick leaves the saved model alone.
- **Model selection** The choice operation needs the SDK-free trait in `crates/core/src/acp.rs` and the model selector in `crates/provider/acp/src/lib.rs`. The test script in `crates/daemon/server/src/server/tests/acp.rs` checks a refusal, a repeated id, saved and session-only selections, reload and a second attached Client. `crates/agent/loop/src/root.rs` passes the existing provider list and config follower to the ACP loop. `agent_loop/active_choice.rs` keeps native Sessions on a native provider when saved defaults change.
- **UI** The Agent Store in `crates/ui/store/src/agent/` owns approval order and sent marks in `prompt_queue.rs` and `prompts.rs`. `replies.rs` reports model errors only to the caller. `crates/ui/app/src/realm/steps.rs` observes both those replies and live permission changes. Under `crates/ui/views/src/`, `prompt.rs` restores the normal note keys after an external choice. `interrupt.rs` and `interrupt/tests.rs` cover the expanded prompt head. The picker test uses `picker/tests/models.rs`. `permission_prompt/tests/external.rs` holds the new keyboard and frame cases beside the existing 1,000-line fixture.
- **Source** T4–T14 scope ruling and T7 scripted switch and prompt tests.

## T8 recovery of the recorded ACP conversation

- **Answer** Prefer advertised `session/resume` and use `session/load` when only loading is available. If the chosen operation fails, keep the transcript readable and report the failure. An interrupted Assistant Turn records that the preceding prompt or Delegated Result may already have reached the CLI. Keep safely pending results separate.
- **Startup** `crates/daemon/server/src/factory/runtime.rs` contained the temporary recovery error. It now reopens the recorded ID. `crates/daemon/server/src/sessions.rs` cancels negotiation when the opener disconnects. `crates/agent/loop/src/root.rs` checks the existing binding because a second bind would reject the recovered Session.
- **Tests** `crates/provider/acp/tests/support/mod.rs` scripts expired and unsupported conversations. `crates/daemon/server/src/sessions/tests/acp.rs` owns the scripted Daemon fixture for timeout, approval and history replay. `crates/agent/session/src/live_session/tests/startup_recovery.rs` reopens the same log twice to check that each interruption appears once. The existing Session Log and native restart tests cover replay and continuation through their own entry points.
- **Source** T4–T14 scope ruling, T8 failing restart tests and ACP startup inspection.

## T9 external Subagent launch and child catch-up

- **Launch** Extend `crates/core/src/providers.rs` and `crates/daemon/server/src/factory.rs` because the Coordinator has only the shared provider interface. The Daemon resolves the trusted profile and returns a lazy startup operation. The Agent refuses an explicit tool list or a restricted Mode before polling it. The CLI receives the definition body and Assignment once, with its own tools and no delegation server.
- **Child loop** In `crates/agent/loop/src/`, `agent_loop.rs` exposes the child entry point to launch. `agent_loop/acp.rs` shares streaming and addressed permission replies with the child. Deliveries queued at the end of the prompt go back to the Coordinator through the existing child handoff.
- **Follow** A follower can join after negotiation or while a CLI waits for a decision. `crates/agent/session/src/live_session/attach.rs` captures the capabilities and outstanding requests at subscription. `crates/daemon/server/src/server/follow.rs` sends both after the child's committed lines. The regression fixture in `server/follow/tests/pause.rs` exercises both at the same sequence.
- **Source** T2 catch-up ruling and T4–T14 scope ruling. The Coordinator test previously reached native credential lookup and the late follower timed out before it received the capabilities.

## T10 follow-ups use the saved conversation

- **Answer** Extend `crates/core/src/providers.rs` and `crates/daemon/server/src/factory.rs` so the Coordinator can request the saved ACP ID through the same provider interface as a first launch. Reopen before recording the new Assignment. Failure or a stop during negotiation refuses delivery and leaves the previous outcome intact.
- **Messages** Queue plain text while a prompt runs. At the next prompt boundary take the Ready User Turns together. A stop leaves unsent text ready for the next explicit Assignment. The CLI handles literal file mentions. `crates/agent/loop/src/agent_loop/delegated_messages.rs` refuses local shell commands and explicit Skills before recording delivery, since the external loop has no Miso command runner or Skill loader. `crates/agent/CONTEXT.md` records this distinction and the interruption of uncertain ACP Assignments.
- **Source** T4–T14 scope ruling and T10 delivery Resolver. The scripted Coordinator tests reproduced native provider lookup on restart, lost input during approval, shell commands recorded as delivered and a user message left waiting for Miso to prepare a File Reference.

## T11 Main relay authorization

- **Launch** Trust the configured Main CLI to pass the one-use key in the stdio server's ACP `env` field to the hidden relay alone. The relay spawns nothing. The socket path goes on argv. A private directory and a separate random key for every launch bind one authenticated connection to the owning Main. Listing `subagent` publishes availability. A silent CLI leaves it unavailable.
- **Lifetime** `crates/daemon/server/src/factory/runtime.rs` opens and reopens roots. The distinct Subagent factory passes no offer. `crates/provider/acp/src/process.rs` strips the relay key from the Client Environment at spawn and revokes access when the CLI exits. The scripted new, resume and exit cases live in `crates/provider/acp/tests/client.rs` and `tests/support/mod.rs` there. `crates/daemon/server/src/sessions/tests/acp.rs` redacts relay credentials before recording scripted traffic and checks that loading gets a new offer.
- **Schema and role** An MCP client can list tools during negotiation. Export the existing definition through `crates/agent/loop/src/tools/subagent.rs` and `crates/agent/loop/src/lib.rs` before the Agent loop starts. The shared prompt now takes Main's optional delegation channel. `crates/agent/loop/src/agent_loop/child_run.rs` passes none and the Session's binding identifies a child.
- **Verification** `tests/daemon.rs` launches the actual hidden command with the schema from the binary's test dependency on the Agent. It checks refusal without a key, stdio listing and exit when the server closes with stdin still open.
- **Source** T11 relay Resolver and T4–T14 scope ruling.

## T12 Main delegation through Miso's Execution Gate

- **Answer** Use the native `subagent` tool. Its Gate Request has no additional user approval. The scheduler waits for admission and the saved start before execution. The scripted MCP test exercises refusal with a pinned ACP definition whose explicit tool list Miso cannot enforce, then starts an unrestricted child. Invalid arguments and requests targeting a different Main's child fail separately.
- **Root** `crates/agent/loop/src/root.rs` selected the ACP driver before native root setup. `crates/agent/loop/src/agent_loop.rs` now wires both drivers to the same Coordinator, registered tool and shared admission. Under `agent_loop/`, `tool_call_assembly.rs` exposes the assembled Item ID for response routing and `child_run.rs` passes no Main to a Subagent prompt. The registered tool still resolves every target through its own Coordinator.
- **Cancellation** The server in `crates/agent/tools/src/mcp/delegation.rs` already drops its reply receiver on MCP cancellation. `crates/agent/loop/src/agent_loop/work.rs` and `crates/agent/tools/src/tool/scheduler.rs` let the Agent withdraw that Item alone. The fixture in `crates/agent/tools/src/tool/scheduler/registered_tests/user_reads_and_cancellation.rs` exercises revocation before the start checkpoint alongside another invocation.
- **Source** T12 Resolver, T4–T14 scope ruling and the scripted Daemon test over the authenticated MCP socket.

## T13 interrupted result delivery and stop precedence

- **Delivery** For an ACP Main, flush Submitting results before sending and mark them Accepted with a successful terminal reply. A failed, cancelled or uncertain prompt leaves them Interrupted. This supersedes T8's use of Accepted for uncertain delivery. A safe Pending result waits for explicit input after a stop or interruption. A clean idle Main may wake. The CLI keeps the conversation. Miso sends each selected result as attributed input data once.
- **Recovery** The recovery decider lives in `crates/core/src/types/continuation.rs`. Its existing startup fixture in `crates/agent/session/src/live_session/tests/startup_recovery.rs` now requires Interrupted across two reopens and checks that selection cannot queue it again. The delivery transition and result steering tests under `crates/core/src/types/tests/` and `crates/daemon/client/src/follow/prompt/read.rs` match the new wire state exhaustively. The Client protocol comment records the 0.2.0 requirement. The Agent glossary defines interrupted delivery.
- **Input** `crates/core/src/projection.rs` provides the same bounded input with child and Assignment identity to both runtimes. `crates/agent/loop/src/agent_loop/resume.rs` shares the existing rule for which outcomes wake Main.
- **Stops** Under `crates/agent/loop/src/agent_loop/`, `root_subagents.rs` keeps a Cancel valid for the active ACP prompt when results arrive behind it. It records a stop before an idle wake even after the last child settles. `root_subagents/tests.rs` exercises that race through command routing and log reopen.
- **Source** T13 Resolver and scope ruling. The scripted MCP test reproduced a missing wake and a rejected Cancel on the still active Assistant Turn. The idle stop fixture reproduced a lost hold on restart.

## Integrating Daemon controls from main

- **Shutdown** A deliberate stop takes precedence while the Server waits for an ACP launch, including when a Client has pipelined more calls. Abandoning the launch cancels the unbound process. The Server sends the stop notice and keeps the connection open until exit. A scripted CLI that stalls during initialization reproduced the missing notice.
- **Scope** The merged Session Registry reached 1,021 lines. Its stored model fallback tests now live in `sessions/stored_model_fallback_tests.rs` alongside the other Registry test modules. The CLI keeps both the private delegation relay and the upstream Daemon and Session commands. The usage guide limits built-in Subagent guidance and progress nudges to native children.
- **Source** Integration Resolver for the upstream Daemon controls and the 1,000-line limit.

## Batch 3 Subagent recovery under ACP Main

- **Recovery** Both Agent loops now use `agent_loop/resume.rs` to continue open Assignments in the child's recorded Mode. The native caller in `crates/agent/loop/src/agent_loop.rs` supplies its existing launch settings. The ACP caller in `agent_loop/acp/delegation.rs` also seeds the Coordinator's launch context at startup and updates it when Main changes model. Uncertain ACP Assignments still settle Interrupted.
- **Evidence** Under `crates/daemon/server/src/server/tests/`, `acp.rs` reuses `following.rs`'s open child fixture. The reopened Main timed out waiting for the native child. After fixing recovery, a direct follow-up after the next restart failed because the Coordinator still lacked a launch context. The scripted CLI now receives one result for each Assignment.
- **Source** Batch 3 recovery review and T4–T14 scope ruling.

## Runtime selection at startup

- **Selection** The Daemon factory matches `ProviderKind::Acp` directly. The stored Session binding takes priority. A Client disconnect can abandon an ACP launch. Explicit native picks require credentials before the Client moves. An ordinary open can still show a transcript with a setup hint.
- **Evidence** T1's proposed `RuntimeKind` repeated the Provider Kind distinction. The Session Registry looked up a native pick before the factory looked it up again. A scripted switch to a profile with a missing credential now checks the error and submits another prompt on the original Session.
- **Capabilities** The live `steering` flag had no producer or consumer. ACP Subagents queue messages at prompt boundaries as tested in T10.
- **Source** Finish review and the runtime selection Resolver.

## Relay test credentials

- **Evidence** The review scanner flagged two fixed test values in `crates/provider/acp/tests/client.rs`. Both came from scripted fixtures.
- **Decision** Each scripted launch uses its temporary directory’s random name as the relay credential. The Main test checks that the relay receives that exact value. The exit test still checks revocation while the Client remains open.
- **Source** Finish review and the credential scan Resolver.

## Finish review repairs

- **Session ownership (A4)** The Resolver approved taking the existing Session writer once after OneRun admission and before any stored CLI load or model selection. The Daemon opens the LiveSession on the blocking pool. The factory reads its locked binding and model, and the Agent takes that same LiveSession. A competing Host gets a busy error before sending CLI traffic. Fresh logs stay lazy.
- **Process lifetime (P1–P4)** The process owner bounds SDK shutdown and cleans up the process group even on a clean leader exit. CLI withdrawal removes a pending permission. A timed-out model pick retires the uncertain connection until the user reopens the Session.
- **Work and replay (L1, L2, L4, L5, A5, A6)** Tree execution accounts for parked external permissions. Transcript replay keeps the final activity state across delegation. A stop can name an earlier result of the same active prompt and takes precedence over queued child input. Startup and the Agent share the durable result wake rule. Main refuses relay calls left at a prompt boundary.
- **Configuration and Clients (A1, D3, D4, D6, D7, U1, U3)** CLI commands accept a bare name or absolute path. A live permission carries its CLI tool call ID for editor correlation and a separate one-use request ID. Editor dismissal leaves the request open. Native recovery retains native model switching and plan handoff rejects an external default before launch. The TUI clears stale MCP arguments and interrupts the viewed child.
- **Coverage and errors (C1–C3)** Scripted launches check the actual Assignment input. Recovery checks use the Session Feed and recorded prompts. Launch, routing and transport errors propagate through the existing error paths.
- **Scope** The Resolver approved all 21 fixes, including the Session writer change and direct consumers of the live permission and root interfaces. The checks use scripted agents. Live account checks remain unverified.

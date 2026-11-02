# Agent

Decisions: ADR-0011 (Session as shared state), ADR-0012 (`Same`), ADR-0008 (layers). Vocabulary (Session, Turn, Item, Steering, Subagent Run): `src/agent/CONTEXT.md`. Do not restate it here.

## Shape

- The Session is an immutable value (`src/agent/types/mod.rs`). Every change is copy-on-write through `LiveSession::update` (`src/agent/live_session.rs`), which publishes on a `watch` channel only when `!before.same(&after)` and wakes the background saver (`live_session/saver.rs`).
- The UI reads it through `SessionView` (`observe`, `subscribe`, `wait_for`, `is_closed`), wrapped by the Agent Store. Only the Agent holds a `LiveSession`.
- The loop is `run_agent_loop` in `src/agent/loop_task.rs`. Entry points: `agent_task_with_modes` and its `_and_shell`, `agent_task_with_skills`, `_and_tools` variants for tests; `agent_task_with_subagents` and `child_task` for the real root and children. `runtime_tools` builds the Tool Registry.
- Loop state is typed: `WorkState` (scheduler, materialization, startup-call permission), `CallState` with `CallPhase::{Idle, Streaming, DrainingTools}`, `ModeState`, `LoopEnv`.

## Command protocol

`Command` and `Decision` live in `src/agent/protocol.rs`. The UI sends; the Agent decides what each means. A Composer submission is raw text (`SubmitComposer`); `resolve_submission` (`src/agent/command/submission.rs`) turns it into `ResolvedSubmission::{UserInput, Builtin}` once, at the boundary, and `handle_submission` records `AcceptedSubmission` or a `SubmissionError` on the Session.

Each loop phase matches `Command` exhaustively: `process_idle_command` and `process_stream_command`. Children accept only the set in `child_command_allowed`.

## Cancel, steering and coalesced Sessions

- `Cancel` while streaming drops the stream, runs `cancel_and_drain_scheduler` (`loop_task/scheduler_reducer.rs`: cancel the scheduler, await every settle event, mark running tool items cancelled), then `interrupt_assistant_turn`. A stream that ends with tools open parks in `CallPhase::DrainingTools`; `interrupt_pending` and `interrupt_deferred` run the interrupt once the last call settles.
- Steering is only a Ready User Turn. `work.allow_startup_call = session.has_ready_user_turn()` after an interrupt starts the next provider call. Tests: `tests/agent_loop/steering.rs`, `submitting_gap.rs`.
- Several `update` calls can land before the UI wakes, so one published Session may hold a Cancel, the interrupted turn and a new steering turn together. The UI therefore reads the latest Session once per frame (`AgentStore::pin_root`). UI code must derive state from the Session it observes, never from the sequence of publishes. Regression: `a_steering_turn_coalesced_with_the_cancel_shows_the_spinner` in `src/ui/realm/model/tests.rs`. See `effects-and-session.md`.

## Neighbours

- Materialization (`src/agent/materialization.rs`, `MaterializationCoordinator`): resolves `@path` file references (`file_reference.rs`) and Skill content into Tool Items before a User Turn becomes Ready. Cancel restores it (`restore_cancelled_materialization`). Tests: `tests/agent_loop/materialization.rs`.
- Projection (`src/agent/projection.rs`): `prompt_projection_with_limits` builds the stateless `PromptProjection` (system context, `RuntimeContext` with todos, turns, eligible tool definitions) from the Session on every call (ADR-0010).
- Subagents: `src/agent/subagents.rs` (`SubagentCoordinator`, `LaunchContext`, `ChildEvent`), loop glue in `loop_task/root_subagents.rs` (`route_command`, `drain_children`), the `spawn_agent` and `stop_agent` tools in `src/agent/tools/subagent.rs` (`delegation_tools`, root-only). Each child has its own `LiveSession` started by `LiveSession::start_child`.
- Definitions: `src/agent/definitions.rs` (`AgentCatalog::load`) reads Markdown with frontmatter from `<config dir>/agents` and `.miso/agents`; `AgentDefinition::resolve` snapshots inherited settings.

## Add a Command

Model: `AddSessionShellRules` and `RemoveSessionShellRule`, commit `df7e75d` (protocol, loop, harness, tests) with the UI sender in `dad3edb`.

1. Add the variant to `Command` in `src/agent/protocol.rs`; extend `command_variants_exist` in that file.
2. Handle it in `process_idle_command`, `process_stream_command` and the startup select loop's `Command` match (`loop_task.rs` ~2107-2180); the compiler forces this.  Decide whether `child_command_allowed` lets a child receive it.
3. Mutate only through `LiveSession::update`; a no-op must return before changing anything so nothing publishes. Report failure with `send_error`, leaving the Session as it was.
4. Test through the loop with the harness (`src/agent/loop_task/harness.rs`) and an end-to-end case in `tests/agent_loop/`. See `testing.md`.
5. If the UI sends it, use `AgentStore::dispatch` (`src/ui/store/agent.rs`); see `ui-components.md`.
6. Add any new term to `src/agent/CONTEXT.md` in the same change.

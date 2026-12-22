# Agent

Decisions: ADR-0011 (Session as shared state, changed only by Session Events), ADR-0012 (`Same`), ADR-0008 (layers), ADR-0020 (lasting Subagents: one loop per Assignment). Vocabulary (Session, Turn, Item, Steering, Subagent): `src/agent/CONTEXT.md`. Do not restate it here.

## Shape

- The Session is an immutable value (`src/agent/types.rs`). It changes only by `SessionEvent`s (`src/agent/types/event.rs`). Deciders (`*_deciders.rs`, `decider.rs`) are pure `&self` functions that check a change and return its events; `Session::fold` applies one event copy-on-write, by id, with no business logic.
- `LiveSession` (`src/agent/live_session.rs`) is the single writer. `draft()` gives a `SessionDraft`; `SessionDraft::apply` folds one decider result and validates once; `commit(request_id, draft)` sends the events to the Session Log writer as one batch and updates its followers as it commits; `sync_feed_if_changed` then syncs the Feed's start state when the Session moved (`!before.same(&after)`). `change(|draft| ..)` is draft-then-commit for the loop's own steps. `stream(LiveDelta)` applies streaming text, reasoning and tool progress and updates followers as it streams, logging nothing. `LiveState`, settings and accumulation change through the draft's `&mut` accessors and are never logged. A failed log write is published once as an error and the Session goes on unsaved.
- A request (`Command::Request{request_id, session_id, reply, action}`) opens a scope with `begin_request`; every commit until `finish_request` is appended as one batch carrying the id, then the one `Reply` (`Accepted{seqs, outcome}`, `Rejected`, `Failed`) is sent once the batch is appended, not after the writer syncs. A known id is answered from the index with its reply; a suspended request is held `Pending` and a retry of it joins the original. The index is rebuilt from the log on open.
- Clients read it through the Feed (`FeedHandle::attach`, `src/agent/live_session/attach.rs`), folding `SessionUpdate`s into a `Replica` (`src/agent/replica.rs`); the UI's Agent Store does it in its `Remote`. Only the Agent holds a `LiveSession`.
- The loop is `run_agent_loop` in `src/agent/agent_loop.rs`. Tests and callers configure it through `LoopConfig` and `run_agent_loop`; `agent_task_with_subagents` and `child_task` are the real root and children. `runtime_tools` (`src/agent/tools.rs`) builds the Tool Registry.
- Loop state is typed: `Work` (`agent_loop/work.rs`: scheduler, materialization and the start latch), `ProviderCall` (`agent_loop/provider_call.rs`, phases `Idle`, `Starting`, `Streaming`, `DrainingTools`), `ActiveChoice` (`agent_loop/active_choice.rs`: Provider, Model, reasoning effort and Mode, changed only there), `LoopEnv`.

## Command protocol

`Command` and `Decision` live in `src/agent/protocol.rs`. The UI sends; the Agent decides what each means. A Composer submission is raw text (`SubmitComposer`); `resolve_submission` (`src/agent/command/submission.rs`) turns it into `ResolvedSubmission::{UserInput, Builtin}` once, at the boundary, and `handle_submission` replies with the accepted `Outcome` or a `SubmissionError`.

One `dispatch_command` (`agent_loop.rs`) matches `Command` exhaustively, given the Provider Call's `CallStage` (`Idle`, `Starting`, `Streaming`). The loop has a single biased `select!` in every phase: write failures, command, call, child event, rules, scheduler, saves. Children accept only the set in `child_action_allowed`. The user's text and `!cmd` addressed to a Subagent do not go through it: `route_command` reads them first and `delegated_messages` delivers them.

## Cancel, steering and coalesced Sessions

- `Cancel` while streaming drops the stream, calls `Work::stop(StopPoint::Cancel(CallStage::..))` (the other stop points are `Shutdown` and `NewSession(CallStage)`), which runs `Work::drain` (cancel the scheduler, settle every event through `Work::reduce`, mark running tool items cancelled), then recovers or interrupts the turn. A stream that ends with tools open parks in `DrainingTools`; `ProviderCall::take_interrupt` hands the deferred interrupt to `Work::after_decision` or `Work::after_scheduler_event`, which run it once the last call settles.
- Steering is only a Ready User Turn. The start latch's `after_interrupt` transition (open exactly when a Ready User Turn is queued) starts the next provider call. Tests: `src/agent/agent_loop/tests/integration/steering.rs`, `submitting_gap.rs`.
- Several commits can land before the UI wakes, so one published Session may hold a Cancel, the interrupted turn and a new steering turn together. The UI therefore reads the latest Session once per frame (`AgentStore::pin_root`). UI code must derive state from the Session it observes, never from the sequence of publishes. Regression: `a_steering_turn_coalesced_with_the_cancel_shows_work_once_the_cancelled_turn_settles` in `src/ui/realm/steps/hold_tests.rs`. See `effects-and-session.md`.

## Neighbours

- Materialization (`src/agent/materialization.rs`, `MaterializationCoordinator`): resolves `@path` file references (`file_reference.rs`) and Skill content into Tool Items before a User Turn becomes Ready. Cancel restores a root's load (`restore_cancelled_materialization`), while a Subagent's stays queued. Tests: `src/agent/agent_loop/tests/integration/materialization.rs`.
- Projection (`src/agent/projection.rs`): `prompt_projection_with_limits` builds the stateless `PromptProjection` (system context, `RuntimeContext` with todos, turns, eligible tool definitions) from the Session on every call (ADR-0010).
- Subagents: `src/agent/subagents.rs` (`SubagentCoordinator`, `LaunchContext`, `ChildEvent`), loop glue in `agent_loop/root_subagents.rs` (`route_command`, `drain_children`), the `subagent` tool in `src/agent/tools/subagent.rs` (`delegation_tools`, root-only; one enum of `start`, `message` and `stop`). A `message` the coordinator holds waits in the tool's own task, and the coordinator answers it directly (a call that is gone has its message dropped), so main's loop stays free to import the result it waits for; a held message nobody waits for, the user's, settles through `MessageSettled`. Each child has its own `LiveSession` started by `LiveSession::start_child`.
- Definitions: `src/agent/definitions.rs` (`AgentCatalog::load`) reads Markdown with frontmatter from `<config dir>/agents` and `.miso/agents`; `AgentDefinition::resolve` snapshots inherited settings.

## Add a Command

Model: `AddSessionShellRules` and `RemoveSessionShellRule`, commit `df7e75d` (protocol, loop, harness, tests) with the UI sender in `dad3edb`.

1. Add the variant to `Command` in `src/agent/protocol.rs`; extend `command_variants_exist` in that file.
2. Handle it in the `Command` match of `dispatch_command` (`agent_loop.rs`), refusing it in the phases where it cannot apply; the compiler forces this. Decide whether `child_action_allowed` lets a child receive it.
3. Change the Session only through a decider applied to a draft and committed (`LiveSession::change` or `draft`/`commit`); never add a `&mut` mutator to `Session`. A no-op emits no events and touches nothing, so nothing publishes. A rejected request commits a `Rejected` event so a retry gets the same reply. Report failure with `send_error`, leaving the Session as it was.
4. Test through the loop with the harness (`src/agent/agent_loop/harness.rs`) and an end-to-end case in `src/agent/agent_loop/tests/integration/`. See `testing.md`.
5. If the UI sends it, add a named Agent Store action that sends it (`src/ui/store/agent.rs`); see `ui-components.md`.
6. Add any new term to `src/agent/CONTEXT.md` in the same change.

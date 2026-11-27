# Deep modules for the last allowlisted files

Epic: bd `miso-7zfa` (follow-up to [human-sized files](../2026-11-15-human-sized-files/design.md)). Status: approved.

## Problem

Three files remain on `scripts/file-size-allowlist`. Each is large because a lifecycle lives in one wide interface rather than behind types whose private state enforces its rules, so a mechanical split would only move lines:

| Layer | File | Lines | Symptom |
|---|---|---|---|
| 1. Session | `src/agent/types.rs` | 1,810 | About 100 `pub`/`pub(crate)`/`pub(super)` methods on one `impl Session`. To learn which transitions are legal for a User Turn you read the whole file, because the rules live in Session methods rather than in the turn types. |
| 2. Agent loop | `src/agent/loop_task.rs` | 2,977 | `run_agent_loop` is one long function; its children still share `pub(super)` fields (bd `miso-7zfa.9`). |
| 3. Model | `src/ui/realm/model.rs` | 3,681 | One UI Model owns pickers, prompts and frame steps (bd `miso-7zfa.7`). |

Who has the problem: anyone changing the Agent loop, recovery, the Session model or the UI Model.

## Scope (agreed)

- **In:** one spec, delivered as a three-layer stacked PR: Session, then the Agent loop on top, then Model on top. Each layer takes its file to 1000 lines or fewer and off the allowlist by finding deep modules, not by moving `impl` blocks. Callers may change.
- **Out:** the Session Record format, config, and user-visible behaviour of the UI and the Agent, except the select order recorded under Layer 2 (a command now beats a child event or a finished save that becomes ready at the same moment, a provider startup now beats a child event, and a scheduler event now beats a finished save) and the /clear failure path below.

## Constraints

- `Session` is an immutable value changed by copy-on-write; `Same` detects change by pointer, so a refused or no-op update must not touch an `Arc` (ADR-0011, ADR-0012).
- Every transition refuses the states the stored-Session rules forbid, so nothing re-validates a trusted `Session` (ADR-0003). Loading stays `RawSession` → `TryFrom` → `validate`.
- `LiveSession::update(|s| …)` (`live_session.rs:209`) is the only way to change the live Session, and it publishes only when `!before.same(after)`.
- No test is deleted or weakened; tests move or are rewritten only where an interface they drive changes (ADR-0003: test at the edges).

## Layering

Session goes first because the Agent loop is the only production driver of most Session transitions (see "Driver concentration" below), so the loop's design depends on Session's new interface. Model reads the published Session only, so its layer is independent of the other two and goes last only to keep the stack linear.

## Research

### Layer 1: Session

#### Who calls what (production only)

| Group | Methods | Production callers |
|---|---|---|
| A. Identity and accessors | `id`, `kind`, `turns`, `live`/`live_mut`, `delegated`, `with_settings` | everywhere; the UI reads only |
| B. User Turn lifecycle | `create_pending_user_turn`, `append_to_user_turn`, `open_accumulation_turn_id`, `reopen_accumulation`, `start_user_turn_materialization`, `attach_user_turn_snapshots`, `mark_user_turn_ready`, `reject_user_turn`, `select_ready_user_turns`, `mark_submitting_user_turns_done`, `revert_submitting_user_turns_to_ready`, `recover_submitting_user_turns`, `recover_materializing_user_turns`, 6 status queries, `pending_restorations`, `acknowledge_restorations` | loop_task (LT), scheduler_reducer (SR: attach, reject), live_session (LS: recovery), UI (`has_pending/submitting_user_turn`, restorations) |
| C. Assistant Turn streaming | `start_assistant_turn`, `append_response_text`, `append_reasoning_summary_delta`, `start/complete_reasoning_item`, `await_tool_response`, `resume_assistant_continuation`, `finalize_assistant_turn`, `interrupt_assistant_turn` (11 LT sites), `recover_open_tool_response_turns`, 4 status queries | LT (`handle_stream_event` mainly), LS (recovery), UI (status queries) |
| D. Provider Tool Item lifecycle | `append_provider_tool_call`, `set_provider_tool_item_input_by_provider_item_id`, `prepare/start/approve/settle_provider_tool`, `complete_tool_item`, `cancel_running_tool_items`, `provider_tool_item`, `tool_item_status`, `has_open_tool_item` | LT, SR |
| E. Questions and approvals | `awaiting_approvals`, `asked_questions`, `ask_provider_question`, `withdraw_asked_questions` | LT; UI reads the two queries |
| F. Delegation and child-result delivery | `delegation`, `settle_delegation`, `import_child_result`, `has_pending/submitting_child_results`, `select/accept/revert_child_results` | LT, LS, root_subagents, subagents, projection, UI reads |
| G. Settings and shell rules | `settings`, `replace_settings`, `set_model`, `shell_rules`, `add_shell_rules`, `remove_shell_rule` | LT, app.rs, subagents, UI reads |
| H. Checklist | `todos`, `replace_todos` | SR writes; projection and UI read |
| I. Durable snapshot and validation | `durable_snapshot`, `durable_eq`, `is_root_without_turns`, `is_valid`, `debug_assert_valid`, `validate` | session saver, session store |

Dead or alias production methods: `append_tool_call` (`#[doc(hidden)]`, tests only), `interrupt_open_tool_items` (alias of `cancel_running_tool_items`), `tool_item_output` and `submitting_user_turn_id` (tests and internal only).

#### Where the depth already is

| Module | Lines | Owns | Depth |
|---|---|---|---|
| `tool_item.rs` | 1109 (about 940 production) | `ToolItemLifecycle` state machine (pending → prepared → approved → started → settled), IDs, gate, approval, clearance | **Deep.** Session only finds the item and applies the planned transition. |
| `tool_lifecycle.rs` | 267 | Exec vs Question lifecycle | Deep |
| `live.rs` | 456 | `LiveState` with its own setters and `Same` | Deep |
| `user_turn.rs` | 263 | `Accumulation` transitions; `UserTurn` **getters only** | Shallow: every User Turn status transition lives in Session (B) |
| `assistant_turn.rs` | 351 | `pub(super)` item mutators; text and reasoning merging lives in Session | Shallow |
| `delegation.rs` | 266 | `DelegationMetadata`, delivery state types; no transitions | Shallow: delivery transitions live in Session (F) |

#### Coupling that constrains the seams

- **Locating turns.** `update_turns_where`/`turn_indices_where` serve B, C and F. `last/streaming/awaiting/open_assistant_turn(_mut)` serve C, D and E. Locating a turn is Session's job, and it's the shared mechanism.
- **Session-wide rules.** Call-id uniqueness (`has_tool_call_id`) couples B and D. "At most one Pending User Turn" and "at most one active Assistant Turn" guard B and C. `validate` checks rules across every group.
- **Smaller links.** `complete_reasoning_item` reads `settings.model.provider()` (C depends on G), and `record_settings_model` writes durable `kind` (G depends on I).
- **Driver concentration.** The Agent loop is the only production driver of B, C and D (with SR for materialization and scheduling), and LS uses only the recovery set (`recover_startup_session`, LS:420).

#### Concern map

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Tool Item lifecycle | `ToolItemLifecycle` in `tool_item.rs` | reuse | D is already deep |
| User Turn status transitions | Session methods (B) | modify | Move the rules into the User Turn types |
| Assistant streaming merge | Session methods (C) | modify | Move the rules into `AssistantTurn` |
| Child-result delivery | Session methods (F), state types in `delegation.rs` | modify | Move the transitions next to their state |
| Locating turns | private Session helpers | reuse | Shared by B, C, D, E and F |
| Session-wide rules and validation | `validate`, `has_tool_call_id`, guards | modify | Move to `types/durable.rs` (human-sized-files T14); the guards stay in Session |
| Dead and alias methods | `append_tool_call`, `interrupt_open_tool_items`, `tool_item_output`, `submitting_user_turn_id` | delete | Not used in production |
| Change detection | `Same`, `Arc::make_mut` after checking the planned change | reuse | ADR-0012 |
| `SessionValidationError` placement | Lives in `types/durable.rs` (human-sized-files T14), re-exported from `types` | modify | It is Session's invariant error, not only the parse error: the live transitions `replace_todos`, `add_shell_rules`, `remove_shell_rule` construct it, so it belongs with Session or in its own error module (review F12) |
| User Turn intake (accumulation, restorations, session-wide User Turn rules) | `UserTurnIntake` held by Session; group B `impl Session` in `types.rs` | modify | Revised after T5 stopped at 1254 lines: move group B's `impl Session` beside the private User Turn state machine in `types/user_turn/intake.rs` (the T4 `delegation.rs` shape). Depth comes from narrowing `UserTurn` transitions and intake mutators to that module; a separate rules type that borrows `&mut turns` was rejected as shallow |

### Layer 2: Agent loop

#### Structure today

`src/agent/loop_task.rs` is 2,977 lines (child test modules declared at 2955–2977 live elsewhere).

| Concern | Items (lines) | ≈Lines |
|---|---|---|
| Imports, `TURN_ACTIVE_REFUSAL` | 1–61 | 61 |
| Entry points | 4 test-only wrappers (63–174, 227–260); `runtime_tools` 176–225; `agent_task_with_subagents` 262–361; `child_task` 363–405 | 343 |
| Role and child plumbing | `NextChildEvent`, `LoopRole`/`ChildRun`, `forward_and_wake` | 81 |
| Provider switch type, launch generation | 459–495 | 37 |
| State bundles | `WorkState`, `SaveQueue`, `LoopEnv`, `ModeState`, `LoopState` 513–609 | 97 |
| `run_agent_loop` | 627–1072 | 446 |
| Child settlement | `settle_outcome`, `child_response`, `final_child_answer` 1074–1145 | 72 |
| Submission | `TurnActivity` … `record_submission` 1147–1275 | 129 |
| Prompt decisions | `Ruling`, `decide_tool_calls`, `answer_question` 1277–1478; `recheck_waiting_approvals` 1538–1571 | 236 |
| Settle rules | `Settled`, `settle_turn`, `interrupt_deferred`, `after_settle` 1480–1536 | 57 |
| Model, mode, provider switching | 1581–1727 | 147 |
| Startup gap | `StartupAction`, `wait_for_stream_start` 1999–2156 | 167 |
| User Turn intake and preparation | 1783–1997, 2522–2539 | 233 |
| Idle and stream command dispatch | 2217–2467 | 250 |
| Provider event reducer | 2512–2520, 2541–2744 | 213 |
| Settings and config saves | 2810–2948 (plus `SaveQueue`) | 139 |
| Other (`/clear`, shell rules, predicates, error maps) | | ≈200 |

- `run_agent_loop` takes 16 positional parameters (628–646). It has three `select!` sites (809, 881, 941) and 9 calls to `shutdown_active_work`. rustfmt gives up inside its nested async blocks (663, 697).
- Its phases are setup, then each iteration's preamble, then one of five states:
  - Preamble (704–759): the child signal, the launch-context refresh, the child exit test and the approval edge.
  - Startup gap: a sub-loop in `wait_for_stream_start` with its own `select!` (2046) and command table.
  - Idle or DrainingTools while the scheduler is busy (808–880).
  - Idle (881–938).
  - Streaming (941–1014).
  - Switching provider: a nested `select!` in `set_model_when_idle` (1642–1666).
  - Teardown follows the iteration (1020–1071).
- `CallPhase` encodes only Idle, Streaming and DrainingTools (`call_state.rs:9-23`). The Starting and Switching phases exist only as sub-loops on the call stack.

#### Who calls what

- **Spawners:**
  - The root loop: `app.rs:267` calls `agent_task_with_subagents`, and `app.rs:248` calls `runtime_tools`.
  - Child loops: `subagents.rs:514` calls `child_task`.
  - The `agent_task_with_*` wrappers have no production caller; only `tests/agent_loop/*` uses them.
- **Consumes:**
  - `Command` over mpsc (13 variants, `protocol.rs:55-95`).
  - `ProviderEvent` stream, `ChildEvent`, `SchedulerEvent`.
  - The rule watch, the `SaveQueue` JoinSet and `live.closed()`.
- **Publishes:**
  - Only through `LiveSession::publish`/`update`.
  - Side channels: `writer.replace`, `RememberSink`, and the `SpawnBinding` refresh (745).
- **Session lifecycles it drives** (SR = `scheduler_reducer.rs`, TCA = `tool_call_assembly.rs`, RS = `root_subagents.rs`):
  - **User Turn:** create/append/reopen, materialization start, ready, reject, select, done/revert. It also queries `has_submitting_user_turn` (14 sites) and `has_ready_user_turn` (11 sites).
  - **Assistant Turn:** start, text, reasoning, await tool, resume, finalize. `interrupt_assistant_turn` has 11 sites.
  - **Tool Items:** approve, settle, complete. TCA and SR drive the rest.
  - **Prompts:** `awaiting_approvals`, `asked_questions`, `withdraw_asked_questions`.
  - **Child results:** select, accept, and revert (7 sites); `settle_delegation`; and RS's `import_child_result`.
  - **Settings and rules.**
  - **`live_mut`** (12 sites).

#### Where the depth already is

| Module | Lines | Owns | Depth |
|---|---|---|---|
| `call_state.rs` | 110 | `CallPhase` transitions | **Shallow**: `phase`, `calls_this_turn` are `pub(super)`; the loop resets the counter (781) and destructures `phase` (807) |
| `tool_call_assembly.rs` | 231 | correlation, limits, question routing | **Deep**, but `item_ids`/`call_ids` leak (read at 719, 739 and by `tests/shell_protocol_errors.rs`) |
| `rule_watch.rs` | 40 | closed-watch spin guard | Deep for its size |
| `scheduler_reducer.rs` | 219 | scheduler events into the Session; cancel drains | Deep logic, coupled both ways: takes `&mut WorkState`, writes `allow_startup_call`/`materialization`, imports loop helpers |
| `root_subagents.rs` | 366 | `ChildSignal` precedence, coordinator, routing | Deep (private fields), but free fns take `Option<&mut RootSubagents>` |
| `SaveQueue` | 38 | serialized config saves | Deep, misplaced inside `WorkState` |

#### Coupling that constrains the seams

- **The `allow_startup_call` latch** is written at 21 loop sites plus 2 in SR, but the writes take only five forms:
  - `= has_ready_user_turn()` after an interrupt (8 sites)
  - `= has_user_turn_provider_start()` (4)
  - `|= settle_turn()` (4)
  - `= false` (6)
  - `= true` on a child Wake (714)
- **Leaked fields:**
  - The launch refresh reads `call.tools().call_ids` (719–744).
  - `calls_this_turn` is written at 781 and read at 790.
  - `TurnActivity::of` reads `work.scheduler`, `work.materialization` and `call`.
  - `work.materialization` is touched at 6 loop sites and 4 SR sites.
- **Tests drive private internals:**
  - `WorkState::new` together with `handle_stream_event`, `handle_scheduler_event` and `cancel_and_drain_scheduler`, in `tests/publishing.rs`, `todo_settlement.rs` and `shell_stream_failure.rs`.
  - Tests build `LoopEnv` by hand.
  - Tests call `settle_outcome` and `child_response` directly.
  - Reshaping any of these means rewriting those tests at the new interface (ADR-0003).
- **Ordering constraints:**
  - **Cancel while streaming:**
    1. Drop the stream.
    2. Revert child results.
    3. Restore materialization.
    4. Drain the scheduler.
    5. Recover the startup gap, or interrupt.
    6. Call `drop_all`.

    Near-duplicate cancel and stop sequences exist at 5 sites (2092, 2298, 2430, 2776, 2188).
  - **Routing:** `route_command` runs before `child_command_allowed` in all 3 dispatchers.
  - **Child signals:** a `ChildSignal` Cancel beats a Wake and is handled before the launch refresh, which runs before a startup call.
  - **Deferred interrupt:** it runs only once the scheduler is idle, or from `after_settle`.
  - **Approval recheck:** edge-triggered.
  - **`select!` order:** biased, with `closed()` first. After T14 there is one select in every phase, in the order closed, command, call (startup or stream event), child event, rule watch, scheduler, saves. So a command now beats a child event or a finished save that becomes ready at the same moment. Likewise a provider startup now beats a child event, and a scheduler event now beats a finished save. This order is deliberate and pinned by a test (T14d).
  - **Teardown order:** drain children, shut down the coordinator, then (child loops only) drain the scheduler, then settle.
  - **Prepared-clone commits** (no publish on refusal, ADR-0012) at 1351, 1463, 1744 and 1862.
- **Session compositions that Layer 1 will absorb:**
  - first-event acceptance (2722–2744)
  - `settle_turn` (1502–1514)
  - the start and recovery predicates (1993–1997, 2746–2774)
  - six inline walks to find a User Turn by id
  - status branching (1944–1988)
  - final-answer extraction (1044–1053, 1110–1145)

#### Candidate seams

No single seam reaches 1000 lines. Projected with all four candidates plus the in-file deduplication: about 950–1,050 lines, so ≤1000 is likely but not certain.

1. **Provider Call** (modify `call_state.rs` and absorb the stream reducer).
   - Interface: `start(stream, tool_names, continuation)`, `next()`, `apply(live, event) -> CallOutcome { admit, settled, failure }`, `cancel()`, `tool_call_ids()`.
   - Hides: `CallPhase`, `calls_this_turn`, the whole `ToolCallAssembly`, first-event acceptance, and the Done/overflow/Error/None endings.
   - Moves: about 320 lines.
   - Deep because it returns `CallOutcome` instead of taking `&mut WorkState`.
2. **Work** (modify `WorkState` and fold `scheduler_reducer.rs` behind private fields).
   - Interface: `admit`, `next_event`, `reduce`, `prepare_user_turn`, `stop(live, StopPoint)`, `interrupt`, `may_start`.
   - Hides: the scheduler, the materialization coordinator, and the latch (its 23 writes become 5 transitions).
   - `StopPoint` (StartupGap, Idle, Stream, Shutdown, NewSession) merges the five stop sequences.
   - Moves: about 280 lines.
   - Shallow if it only moves free functions that still take `&mut WorkState`.
3. **Prompt decisions** (new; glossary "Prompt").
   - Interface: `decide`, `answer`, `recheck`, each returning `Settled`.
   - Hides: `Ruling`, rejection publishing, the prepared-clone commit, and the remember-rule sink.
   - Moves: about 236 lines.
   - Built: prompt decisions return `Option<Applied>` and the loop applies it with `Applied::settle`, instead of taking `&mut CallState`/`&mut WorkState`. Only `live` and `rules` are borrowed.
4. **Config saves** (about 180 lines; takes `saves` out of `WorkState`) and **Child Run** (`observe`, `settle`; hides `provider_failure` and its precedence; about 120 lines).

- **Flagged shallow:** a standalone provider-switch module, while it keeps its own nested `select!` and five borrowed parameters. Revised after T14: an owner that privately holds `ModeState`, the resolved Prompt Mode, the provider handle and the switch is deep through that hidden state, and its nested `select!` stays a private detail. Making Switching a loop phase was rejected because it changes what is served during a switch.
- **In-file deduplication, not new modules** (as modules these would be shallow because they borrow everything):
  - one event-source `select!` and one command dispatcher (about −380 lines)
  - one loop-config struct in place of the 16 parameters and the 4 wrappers (about −110)
  - `RootSubagents::refresh_if_stale` (about −40)

#### Concern map

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Provider call and stream reducer | `CallState`, `handle_stream_event` | modify | Close the phase/counter/assembly leaks; −320 lines |
| Tool-call assembly | `ToolCallAssembly` | modify | Private maps; expose `tool_call_ids()` |
| Scheduler, materialization, latch | `WorkState`, `scheduler_reducer.rs` | modify | Private fields; one stop sequence |
| Prompt decisions | free fns 1277–1571 | new | −236 lines behind a 3-fn interface |
| Config saves | `SaveQueue`, 2810–2948 | new | −180 lines; out of `WorkState` |
| Child settlement | `ChildRun`, `settle_outcome` | modify | −120 lines; owns its private failure |
| Event sources and dispatch | 5 selects, 3 dispatchers | modify | −380 lines of duplicated arms |
| Entry points | 4 wrappers, 16 args | modify | −110 lines |
| P2 revision after T14 (agent_loop.rs at 1578) | – | modify | Three more seams: T14b, Composer Submission module (about −180); T14c, Mode/model/provider-switch owner (about −300); T14d, in-file deduplication plus ChildRun start and finish (about −160). Rejected: an entry/wiring module (it only moves code) and Switching as a loop phase |
| Tool registry assembly | `runtime_tools` | modify | Belongs in `src/agent/tools.rs` |
| Session compositions | 1502–1514, 1993–1997, 2722–2774 | deferred: bd miso-p4xr | Layer 1 absorbs them |
| Error maps | 2469–2497 | modify | `From` impls |
| Subagent glue, rule watch, shell rules, submission | as is | reuse | Already fit |

#### Naming

Rename the module to `agent_loop`:
- "Agent loop" is already used in `CONTEXT.md:40`, ADR-0008 and ADR-0011.
- The integration suite is `tests/agent_loop/`, and the function is `run_agent_loop`.
- `loop` is a Rust keyword, so `agent/loop/` would need `r#loop`.

The rename touches `src/agent.rs`, `app.rs`, `subagents.rs`, 13 test files and two docs. Add **Agent loop** to the root `CONTEXT.md` in the same change.

#### Dead code and aliases

- `let _ = stop_reason;` (2672).
- `after_settle`'s doc promises a return value it doesn't have.
- Pass-throughs and single-caller functions: `start_save` is a pass-through, and `publish_mode` and `set_active_mode` each have one caller.
- `root_scoped_command`'s `root == owner` check is always true at its only production call.
- `signal_child_cancellation` nearly duplicates `cancel_children`, but they differed: the former propagated a failed `request_cancel_all` with `?`. Replacing it publishes that error to the Session and lets /clear drain work before `drain_children` fails with the same error.
- `Ruling` has two impl blocks.
- `can_start_provider_call` and `has_user_turn_provider_start` overlap.
- The four wrapper entry points have no production caller.

### Layer 3: Model

#### Structure today

`src/ui/realm/model.rs` is 3,681 lines: one `impl<T: MisoTerminal> Model<T>` (576–3600), a `#[cfg(test)]` impl (3602–3678), and 45 fields (423–500).

| Concern | Fields | Code | ≈Lines |
|---|---|---|---|
| Imports, consts | – | 1–104 | 104 |
| Startup inputs | `selection_metadata` 485 | 188–276 | 88 |
| Construction, mounting | `app`, `terminal` | `ModelOpts` 502–584; `new`/`new_test` 586–733 (duplicate init); `mount_*` 735–865 | 362 |
| Turn summary, hold, git probe | `git_probe`, `git_schedule` | 867–1015 | 149 |
| Frame steps | `observed`, `handled_*`, restorations | 1037–1416 | 380 |
| Prepare/commit | `stream`, `root_needs_tick`, `session_turn` | 1418–1488 | 71 |
| `update`/`handle` | – | 1490–1570 | 81 |
| Prompt band | `prompt_band`, `config_prompt`, `permission_prompt`, `prompt_calls`, `question_prompt`, `question_shown` | 1572–1709, 1915–2060, 2101–2130, 3003–3039 | ~350 |
| Submission, Composer, history | `history`, `composer_line_count` | 1711–1913, 2219–2244, 2826–2838, 2982–3000 | ~260 |
| Permissions panel, inspector | `agents`, `inspector` | 2062–2188 | ~110 |
| Pickers | 486–494 | types 145–186, 278–421; methods 2190–2874 | ~796 |
| Theme, current model and mode | 483–484 | 2876–2968 | 93 |
| Run loop, banner, restore | 472–495 | 3074–3253 | 180 |
| View and layout | `checklist_rows`, `agent_blocks` | 112–143, 3255–3599 | ~375 |
| Test-only | `publisher` | 3602–3678 and others | ~207 |

#### Who calls what

- **Production entry:**
  - `app.rs:163-166` calls `new_with_io`, `set_agent_catalog`, `set_external_quit` and `run`.
  - `slash/catalog.rs` imports `StartupSelectionMetadata`.
- **The loop** (`run_loop`, 3104) runs `app.tick` one event at a time, then `frame_or_wake`, then `process_realm_messages`, then `update`. `update` is `handle` plus `probe_when_work_ends` plus `sync_focus`. It draws only on a due Tick.
- **A frame** (`draw_frame`, 1445) runs `begin_frame` (which drains background messages, then calls `observe_agent`), then `prepare_frame`, then `view`.
- **`UiMsg`** (30 variants, `types.rs:52-104`) comes from:
  - the Composer: submit, changed, history, todos, mode, interrupt, and 11 picker variants
  - the prompts: `Decide`, `QuestionReply`, `Interrupt`
  - Config: `ConfigClose`, `ApplyTheme`
  - the permissions panel: `PermissionsClose`
  - `GlobalEvents`: `InspectKey`, `Tick`
  - background work: `GitProbeFinished`, `FileReferenceSearchFinished`
- **Visibility is wider than its use:** `update`, `process_realm_messages`, `view` and `send_agent_command` are `pub` but have no callers outside `model.rs` and its tests.
- **Tests read private state:**
  - `model.terminal` ×123, `model.stream` ×48, `model.app` ×35
  - `todo_layout_metrics`, `footer_rows`, `layout_metrics` and `layout_areas`
  - `ActivePicker::References`, `file_references`, `composer_line_count` and `prompt_desired_height`

  Any seam that moves this state means rewriting those tests at the new interface.

#### Where the depth already is

| Module | Lines | Owns | Depth |
|---|---|---|---|
| `store/agent.rs` `AgentStore` | 225 | pinned root, Agent Link, `dispatch` | Deep |
| `store/ui.rs` `UiStore` | 241 | 10 facts, pure `reduce` | Shallow by design; depth is in `TurnState`, `PromptQueue` |
| `store/turn.rs` | 439 | `shown_turn`, override/hold/cursors | Deep |
| `store/screen.rs` | 142 | base/keys precedence | Deep (one function) |
| `realm/steps.rs` | 455 | per-slice moved predicates | Deep |
| `realm/prompts.rs` `PromptQueue` | 519 | first-waited order, sent overlay | Deep |
| `realm/agents.rs` `AgentViews` | 425 | children, launch order, inspector | Deep |
| `composer_history.rs` | 231 | entries, browse position | Deep |
| `git_probe.rs` `ProbeSchedule` | 271 | one probe plus rerun | Deep; probe fn and spawn stay in Model |
| `file_reference.rs` | 701 | discovery, ranking | Deep; the search worker protocol is in Model |
| `slash/picker.rs`, `catalog.rs`, `render.rs` | 291/208/218 | filter/select, catalogs, draw | Deep; per-kind behaviour (`ActivePicker`) is in Model |
| `views/stream_section.rs`, `checklist.rs`, `agent_blocks.rs` | 341/361/402 | scrollback plan, memoised rows | Deep |
| `components/prompt.rs` and the 3 prompts | 648–843 | tabs, arming, drafts, keys | Deep |
| `components/composer.rs` | 917 | editing, keys to `UiMsg` | Deep, but Model drives it through string attrs and mirrors its state |
| `terminal.rs` | 652 | inline viewport, history insert | Deep |

#### Coupling that constrains the seams

- **Shared predicates and effects** (grep counts): `close_picker()` ×20, `prompt_active()` ×12, `sync_focus(` ×12, `write_turn(` ×10, `active_picker` ×26.
- **Two meanings of "prompt on screen":**
  - `prompt_active` covers approval and question prompts (1654).
  - The band and the Screen also count the Config Prompt (1600–1615).
  - The band's precedence rule (1601) and its height's precedence rule (2010) differ in form.
- **Correlated `Option`s:** `prompt_calls` and `question_shown` can never both be set, yet a `Shown` enum already exists (107–110).
- **Mirrored state:**
  - `composer_line_count` copies the Composer's `line_count`.
  - The Composer's own `picker: PickerState` copies `active_picker` (kept in step at 2859–2874).
- **Shared write target:** pickers, restorations and history all write through `write_composer`/`replace_composer`, which fires `composer_changed` (2982–3000).
- **Showing a prompt touches three other concerns:** it closes the picker, collapses the checklist and moves focus (1971–2006).
- **Frame ordering:**
  - Background results are drained before the Agent is observed.
  - Prompts run before `settle_submission`, so a picker, Config Prompt or panel never opens under a prompt.
  - Settlement runs before restorations.
  - The agent-picker refresh runs after the new-session and agents steps.
  - `prepare_frame` syncs the band, then publishes its rows, then prepares the inspector or the transcript; `view` reads those rows.
- **Layout** reads `&ActivePicker`, the band and two memos, in a two-pass calculation (3392–3439).
- **`selection_metadata`** is read at 31 sites.

#### Candidate seams

1. **Pickers** (bd `miso-7zfa.7`), held by the Model.
   - Interface: `open`, `open_providers`, `input -> PickerEffect`, `search_finished`, `refresh_agents`, `shown`.
   - Hides:
     - `ActivePicker`, `CommandPicker`, `ProviderPicker`
     - the search generation and worker
     - the Help `q`/`?` rule and the Agents Space toggle
     - the Files query replay
     - the provider chain
   - Moves: about 800 lines, with about 80 lines of glue back.
   - Deep only if the per-kind dispatch moves inside it; keeping `picker()/picker_mut()` with a `match kind` in Model would be shallow.
   - ADR-0014: a Model-held module follows the prompt-band precedent (ADR-0014:31). Putting `ActivePicker` in `UiState` would make the pure reducer own a search that spawns a thread, so that option is rejected.
   - Alternative: Composer Pickers move to the Composer, and Modals get `Keys::Modal`. This is closer to ADR-0014 and removes the Composer's mirror, but it changes key routing.
2. **Prompt band owner** (`screen::PromptBand` is taken, so it needs a name).
   - Interface: `show -> BandChange`, `decide`, `reply`, `fail_question`, `reject_decision`, `interrupt -> Handled|NotMine`, `open_config`/`close_config`, `kind`, `measure`, `set_theme`.
   - Hides:
     - one enum replacing `prompt_calls`/`question_shown`
     - the three prompt handles
     - the band rows
     - both precedence rules
     - the drawn guard
     - child deny vs root cancel
   - Moves: about 350 lines, with about 50 back.
   - Compatible with ADR-0014.
3. **Root layout**, a pure module.
   - Interface: `measure(LayoutInputs, agents_height) -> Layout`.
   - Hides: the consts, the types, the two-pass calculation and the give-way rules.
   - Moves: about 240 lines, with about 40 back.
   - Deep only behind one entry point; exporting today's `footer_rows`/`layout_metrics` would be shallow.
4. **Step cursors**, two small modules.
   - `ReportedFailures`: hides the `handled_*` maps, root-over-child precedence and the wording (about 110 lines).
   - `Restorations`: `offer`/`take`/`done`/`undo`, hiding deduplication and rollback (about 65 lines).

**Flagged shallow (reject):**
- moving the constructors, mounting, run loop or startup types into child files
- a frame-pacer type
- a generic step trait (ADR-0014)

**The arithmetic does not reach the target.**
- Candidates 1–4 net about −1,375 lines.
- Cleanup and moves to existing owners net about −320:
  - deduplicate `new`/`new_test` (about 65)
  - move the test helpers to `harness.rs` (about 110)
  - move the hold helpers to `store/turn.rs` (about 40)
  - move the git probe spawn to `git_probe.rs` (about 35)
  - move the banner to `views` (about 50)
  - move the theme names to `theme.rs` (about 24)
- That leaves `model.rs` at **about 1,900 lines, not ≤1000**.
- What remains: steps, submission and Composer plumbing, mounting, view, theme, loop, `handle` and inspector.
- Closing the gap needs further seams, for example:
  - a Submission owner over a typed `Shared<Composer>`, removing the string-attr plumbing and both mirrors
  - the inspector draw moved into `AgentInspector`
  - the theme as a shared fact

#### T15 sizing and decision (2026-11-17)

T15 re-measured the arithmetic:

- Candidates 1–4 plus cleanup leave about 1,966 lines, not 1,900. The `[DEBUG-file-ref]` lines and the Providers arms fall inside the Pickers range, so T16 saves nothing extra.
- The further seams net:
  - A1, a typed Composer handle: about −35, plus about −40 off the Pickers glue
  - A2, a Submission owner: about −75
  - B, the inspector into `AgentInspector` (`components/inspector.rs`): about −35
  - C, the theme as a UiStore fact: about −50
- With A–C, `model.rs` projects to about 1,700 lines.
- Two options were sized and do not close the gap:
  - Composer-owned Pickers save only about −60 more.
  - Three further deep seams (layout placements, a pure interrupt decision, selection selectors) save about −250.
- Reaching ≤950 would also need the frame steps, run loop and mounting moved into child files, which this design rejects as shallow.

**Decision:**
- Do candidates 1–4, the cleanup and seams A–C.
- Do not split shallowly.
- Lower the `model.rs` allowlist entry to its measured size. The guard keeps ratcheting it down.
- T16 deletes all 22 `[DEBUG-file-ref]` sites (`model.rs`, `composer.rs`, `file_reference.rs`) and the counters that only feed them.
- T16 replaces the unreachable `PickerKind::Providers` arms with a narrower type of the kinds that can actually be opened.

**Outcome (P3):**
- `model.rs` went from 3,681 to about 2,076 lines. That beats the T15 baseline estimate for the planned seams, but A–C saved less than projected:
  - A: −91
  - B: −29
  - C: −8. The prompts and the Composer are still restyled from one Model method.
- The allowlist entry now holds the measured size.
- Seams with real depth that are left: the layout returns placements, a pure interrupt decision, selection selectors, and the prompts and Composer reading the theme from the UiStore.

#### Concern map

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Picker kinds, draft, provider chain | `ActivePicker` etc. in `model.rs` | new | Pickers: ≈−720 net |
| Picker filter, catalogs, render | `slash/*` | reuse | – |
| File search worker | `model.rs` 145–186, 2398–2509 | modify | Into `file_reference.rs` or Pickers |
| Prompt band, decide/reply/interrupt | `model.rs` (≈350) | new | ≈−300 net; removes correlated `Option`s |
| Prompt order, prompt panels, Screen | `PromptQueue`, `components/*prompt*.rs`, `store/screen.rs` | reuse | – |
| Layout arithmetic | `model.rs` 112–143, 3380–3599 | new | ≈−200 net |
| Failure cursors | `model.rs` 1284–1410 | new | ≈−100 |
| Restoration buffer | `model.rs` 1262–1282, 1789–1828 | new | ≈−55 |
| Hold ordinal | `model.rs` 977–1015 | modify | Into `store/turn.rs` |
| Git probe fn and spawn | `model.rs` 934–961 | modify | Into `git_probe.rs` |
| Theme names, banner | `model.rs` 253–276, 3172–3219 | modify | Into `theme.rs` and `views` |
| `new`/`new_test` duplication | 586–733 | modify | ≈−65 |
| Test publish helpers | 3602–3678, 534–564 | modify | Into `harness.rs` |
| Composer string attrs and mirrors | 1711–1717, 2221–2244, 2859–2874 | modify | The remaining gap to ≤1000 |
| `[DEBUG-file-ref]` tracing | 22 sites in 3 files | delete | Leftover diagnostics; confirmed in T15 |
| Step predicates and order; stream, agents, stores, terminal | `steps.rs`, existing modules | reuse | ADR-0014 |
| Run loop, mounting, startup types | `model.rs` | reuse | Moving them would be shallow |

#### Dead and test-only code

- Unreachable `PickerKind::Providers` arms (2309, 2336, part of 2706).
- `AgentViews::clear()`'s return value is ignored (1140).
- Wider-than-needed visibility: `send_agent_command`, `update`, `process_realm_messages` and `view` are `pub`; `frozen_clock` is `pub(crate)`.
- `[DEBUG-file-ref]` tracing at 22 sites in `model.rs`, `composer.rs` and `file_reference.rs` (from 76a1ee3 and fdc0417).

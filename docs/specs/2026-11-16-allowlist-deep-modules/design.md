# Deep modules for the last allowlisted files

Epic: bd `miso-7zfa` (follow-up to [human-sized files](../2026-11-15-human-sized-files/design.md)). Status: research, awaiting review.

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
- **Out:** the Session Record format, config, and user-visible behaviour of the UI and the Agent.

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

# Session-Owned Prompts

The session is the single source of truth for what is waiting on the user. Tool approvals and questions become session states, commands change them, and the UI derives its prompts from snapshots.

## Problem

Data should flow `UI -> Agent (commands) -> Session` and `Session -> UI (snapshots)`. Today the prompts do not.

- Approval prompts are built from `AgentEvent::ApprovalBatch`, a second copy of facts already in the session's tool items. The agent derives it with loop-only state (`response_done`, `executed`), and the UI rebuilds a queue on top of it (`ApprovalQueue`, `confirmed`).
- Approving a call does not run it. A separate `ExecuteApprovedTools` command releases the batch, and whether it has been released lives only in agent memory.
- Questions run as a tool that blocks on a oneshot channel inside an in-memory `QuestionService` queue. The UI learns about them from `QuestionEvent::Presented/Completed/Withdrawn`.
- Consequences: submitting several decisions races the republished batch, continuation is held back by UI bookkeeping (`displayed_batch`, `questions.has_events()`, `loop_task.rs:877-883`), and nothing about "what is waiting" can be read from the session.

Who has the problem: anyone approving tool calls or answering questions in the terminal UI, and anyone maintaining the agent loop or the UI.

## Scope

**In scope**
- A single permission lifecycle for executable calls, where approving starts the call.
- A question lifecycle in which a question never runs.
- Prompts derived from root and child session snapshots, on today's two panels.
- Approve and deny notes on the `ToolApproval` command, delivered to the model.
- Removing `ApprovalBatch`, `QuestionEvent::Presented/Completed/Withdrawn`, `ExecuteApprovedTools`, `QuestionService` and `QuestionClient`.

**Out of scope**
- The shared `PromptPanel` (tab strip, Review, note editor UI). That is a separate spec built on this one.
- A "N more commands already allowed" line.
- Moving `/model`, `/mode`, `/theme`, `/agents`, `/help` or `/permissions` onto a prompt.
- The `read_roots` missing-directory policy and the `cd` guard for shell permission rules.

## User Stories

- **US-1 (must)** As a user, a tool call that needs a decision waits in the session, and my decision runs or denies it at once.
  - Executable calls go `Pending -> Running(Ungated) | AwaitingApproval -> Approved -> Running -> Settled`.
  - A call that needs no prompt, including one a permission rule permits when it is prepared, stays `Pending` with its canonical arguments and starts as `Running(Ungated)`.
  - `Approved(Auto)` means a rule added later cleared a call that was already waiting; that call starts.
  - Approving a waiting call makes it `Approved(Manual { note })` and starts it. There is no `ExecuteApprovedTools`.
  - Denying a waiting call settles it `Denied`.
- **US-2 (must)** As a user answering a model's questions, a question waits in the session and my answer settles it.
  - `Asked -> Answered(result)` (a decline is an answered result), or `-> Withdrawn` when the turn is interrupted. A question never runs.
  - The model receives the same result JSON as today.
  - An invalid reply leaves the question `Asked` and sends a one-off `Failed` notification.
- **US-3 (must)** As a user, prompts reflect the session and nothing else.
  - A session whose turn is `AwaitingToolResponse` shows the approval prompt for its `AwaitingApproval` calls. Once none are left, an `Asked` question shows the question prompt.
  - Sessions are shown in the order they first had something waiting, kept locally.
  - Today's panels stay. The approval panel loses its "Enter: confirm" step, because each decision takes effect on its own.
- **US-4 (must)** As a user, I can attach a note to an approval decision and the model sees it.
  - Deny: `denied by user: <note>`. Approve: `User note: <note>` appended to the call's result.
  - The editor for typing a note belongs to the shared-panel spec; this story is the protocol and persistence.
- **US-5 (must)** As a user, when a new permission rule covers a waiting call, the call is approved and starts.
- **US-6 (must)** As a user, interrupting works per owner.
  - Esc on a root prompt cancels the turn, as today.
  - Esc on a child prompt denies that child's waiting calls, which then continue. No extra confirmation is needed.
- **US-7 (should)** As a user resuming a session, open calls are cancelled or interrupted, an `Asked` question becomes `Withdrawn`, and nothing is prompted again.

Continuation is not a story of its own: it means every call from a response has a result, and only session state decides that.

## Constraints

- No C dependencies; Rust with tuirealm/ratatui, as today.
- ADR-0003: parse at the boundary, impossible states unrepresentable, tests at component boundaries, soft ~800 production lines per file.
- Alpha software. The persisted format changes to `miso-session-v4` (v3 already carries shell rules on the root), older sessions are unsupported, the golden fixtures are regenerated, and there is no migration.
- Text from the model (question text, options, commands) is untrusted and sanitized before display, as today.
- Only the root session can ask questions (`ToolScope::RootOnly`); children can still need approvals.

## Context

| Concern | Existing | Decision | Requirement |
|---|---|---|---|
| Tool lifecycle | `ToolItemLifecycle`: `Pending(Unprepared\|Prepared)`, `AwaitingApproval`, `Approved`, `Running`, `Settled` (`types/tool_item.rs:223`) | modify | US-1, US-2 |
| Gate to run | The scheduler parks gated calls; `release_approval` (`tool/scheduler.rs:349`) is called only by `execute_approved` (`loop_task.rs:3020`) | modify: release on each decision | US-1 |
| Barrier | `ToolCallAssembly.executed`, `approval_batch()`, `ExecuteApprovedTools` handler, `displayed_batch` (`loop_task.rs:2152, 3004, 3028, 877`) | delete | US-1, US-3 |
| Response complete | Assistant turn status `AwaitingToolResponse`; `response_done` in memory | reuse the turn status | US-3 |
| Approvals while streaming | `ToolApproval` is rejected while a stream is open (`loop_task.rs:1927, 2355`) | reuse | US-3 |
| Rule recheck | `recheck_waiting_approvals` approves but never starts (`loop_task.rs:1454`) | modify: also release | US-5 |
| Question wait | Tool blocks on a oneshot; `QuestionService` FIFO with a `presented` gate; mpsc capacity 1 (`agent/question.rs:273-439`, `tools/question.rs:50`) | delete | US-2 |
| Question validation | `QuestionRequest::validated`, `normalize`, `normalize_note` (`agent/question.rs:138-267`); the request is already persisted as `ToolItem.input` | reuse | US-2, US-4 |
| Resume | `recover_open_tool_response_turns` cancels or interrupts open items; nothing is re-prompted (`types/mod.rs:1324`) | reuse | US-7 |
| UI inputs | `ApprovalQueue`, `question_event`, `QuestionState`; child snapshots in `AgentViews` (`ui/realm/agents.rs:153`) | modify | US-3 |
| Persistence | `miso-session-v3`, exact-match check, golden fixtures (`session_store.rs:13, 481`) | modify: v4 | US-1, US-2 |

**Regression net.** About 21 loop and integration tests, 3 scheduler tests, about 12 domain tests, 3 persistence tests and about 15 UI tests depend on the barrier or on the batch; the question tests assert `QuestionEvent` sequences. They move to commands-in, snapshots-out assertions.

**Gotchas.**
- `Command::ToolApproval` is named with fields at 42 sites (4 production, 38 test, 16 of them under `tests/`).
- The scheduler's `Finished` for a call already settled as `Denied` is ignored (`scheduler_reducer.rs:135`), which keeps deny-then-release safe.
- Children cannot ask questions, so question prompts only come from the root snapshot.

## Architecture

### Domain (`src/agent/types`, pure)

`ToolItem.lifecycle` is `ToolLifecycle::Exec(ToolItemLifecycle) | Question(QuestionLifecycle)`. A question shares the tool item's call header (provider item id, call id, name, input) but has its own states. Every call starts as `Exec(Pending)`; a valid completed `question` call becomes `Question(Asked)`, an invalid one settles `Exec -> Settled(Failed)`.

- Every transition is a method on the lifecycle: `prepared`, `approved(by)`, `started`, `settled(result)` for `Exec`; `asked` moves an unprepared call to `Question`, and `settled(result)` answers (a completed result) or withdraws (cancelled or interrupted) an asked question.
- The question's request is derived from `ToolItem.input` (`question_request()`), not stored twice; `answer` reuses `normalize` against it.
- Session accessors the UI calls: `awaiting_approvals()` (only when the open turn is `AwaitingToolResponse` and every call in it is prepared) and `asked_questions()` (every asked question in call order, once the response is complete; the UI decides what to show first). `has_open_tool_item` counts both kinds. `withdraw_asked_questions()` ends waiting questions when a response overflows.

### Agent loop (the IO edge)

- A completed `question` call is validated and recorded as `Asked`. It is never admitted to the scheduler.
- Scheduler `Prepared`: a call with an approval becomes `AwaitingApproval`; a call without one stays `Pending` with its canonical arguments and starts.
- `ToolApproval { approved, note }`: a manual decision for a call that is not `AwaitingApproval` is answered with `DecisionRejected`. Otherwise approve gives `Approved(Manual { note })` and deny gives `Denied` with the note. The order is transition, persist, commit, `release_approval`, snapshot, so a failed save releases nothing. One `after_settle()` then restarts or interrupts the turn from session state.
- Rule recheck gives `Approved(Auto)` and a release.
- `QuestionResponse`: a valid reply settles the question, then the loop persists and sends a snapshot. An invalid reply sends `QuestionEvent::Failed` and leaves the question `Asked`.
- Deleted: `ExecuteApprovedTools`, `executed`, `approval_batch`, `send_approval_batch`, `displayed_batch`, `QuestionService`, `QuestionClient` and the question tool's behavior. `QuestionTool` stays registered as a definition only (schema, eligibility, root-only scope); its `execute` refuses. A scheduler `Started` for a call the session no longer wants run is rejected instead of acknowledged.

### Persistence and projection

The new states are serialised directly. Each call still projects to a call/output pair for the model. A question's output is today's `QuestionResult` JSON, or "interrupted" when it was withdrawn. The approve note is appended as `User note: <note>`.

### UI (a pure derivation plus local state)

- `prompts(root, children) -> Vec<(Owner, Prompt)>` is a pure function over the root snapshot and each child snapshot in `AgentViews`.
- `PromptOrder` (in `prompts.rs`) holds the first-seen order of owners, plus an in-flight overlay keyed by `ItemId` that hides a decision already sent until a snapshot reflects it (and is cleared when the agent reports an error). `ApprovalQueue` shrinks to the approval prompt being shown and the commands its decisions build. A question's own reply state stays in the question panel's state.
- The panels are unchanged except that the approval panel drops its confirm step. `SessionCommand` scoping of commands is unchanged.

### Seams and tests

| Seam | Tested through |
|---|---|
| Lifecycle transitions | Domain tests on `ToolItem` and `Session` accessors |
| Agent behaviour | `tests/agent_loop`: commands in, snapshots out, no event-sequence assertions |
| `prompts()` | `Session` fixtures in, `Vec<(Owner, Prompt)>` out |
| UI to agent | Model tests: key press in, commands sent out |

## API Design

### Commands (UI to Agent)

```rust
Command::ToolApproval { tool_item_id: ItemId, approved: bool, note: Option<ApprovalNote> } // note is new
Command::QuestionResponse(QuestionResponse)                                               // unchanged
// removed: Command::ExecuteApprovedTools
// unchanged: AddSessionShellRules, SessionCommand
```

`ApprovalNote` is parsed once at the UI boundary: trimmed, non-empty and within the input limit. It shares one implementation with the question note's `normalize_note`.

### Events (Agent to UI)

- `SessionSnapshot` is the only source of state, for the root and for each child.
- Removed: `ApprovalBatch` (with `ApprovalCall` and `ApprovalDecision`) and `QuestionEvent::{Presented, Completed, Withdrawn}`.
- Kept as one-off notifications: `QuestionEvent::Failed`, `Error`, the submission acks and `ToolProgress`.

### Errors

- A manual `ToolApproval` for a call that is not `AwaitingApproval` is answered with `DecisionRejected` (`AlreadyDecided` or `NotWaiting`). That includes a call that is `Approved` but still queued behind `concurrent_tools`: a decision is final, so a denial cannot withdraw it. It is withdrawn only by cancelling the turn.
- A `QuestionResponse` becomes `QuestionEvent::Failed`, and the item stays `Asked`, when it names another session, when the item is not an `Asked` question in the open turn, when the reply fails `normalize`, or when the answer cannot be saved.

## Data Model

```rust
enum ToolLifecycle { Exec(ToolItemLifecycle), Question(QuestionLifecycle) }

enum ToolItemLifecycle {
    Pending(ToolPreparation),
    AwaitingApproval(ToolGate),   // { arguments, approval }
    Approved(Approval),           // Approval { gate, by: Approver }
    Running(Admitted),            // Admitted: Ungated(arguments) | Approved(Approval)
    Settled(Settlement),          // Settlement { result, clearance }
}
enum ToolPreparation { Unprepared, Prepared(arguments) }
enum Clearance { Ungated(ToolPreparation), Approved(Approval), Denied(ToolGate), Unanswered(ToolGate) }
enum Approver { Auto, Manual { note: Option<ApprovalNote> } }

enum QuestionLifecycle { Asked, Answered(ToolResult), Withdrawn(ToolResult) }
```

- The approval facts travel `Approved -> Running -> Settled`, so the note survives until the result is built. `Clearance` keeps the gate of a denied call and of a call cancelled while it waited, and makes a `Manual` approval of a never-gated call unconstructable.
- A decline is an `Answered` result (`QuestionResult` already encodes it); `Withdrawn` holds the interrupted result the model reads.
- A running call that needed no approval carries its canonical arguments in its type, so it cannot run unprepared. `Unanswered` (cancelled or failed while it still waited) pairs only with a `Cancelled` or `Failed` result.
- `Session::validate` enforces what the types cannot: a `Denied` result needs a `Denied` clearance, an `Unanswered` clearance needs a `Cancelled` or `Failed` result, a provider `Exec` call that is `Running` or `Completed` needs canonical arguments, and a `Question` lifecycle is allowed only for the provider's `question` tool.
- Format `miso-session-v4`. The golden fixtures are regenerated; there is no migration.
- The UI's order and in-flight overlay are in-memory only.

## Trade-offs

**Alternatives considered**
- Keep the batch and send decisions on each Enter: smallest change, but the UI would still be built from an event stream and keep rebuilding a queue.
- A stored `prompt` key on the session: duplicates facts the tool items already hold and can disagree with them.
- Questions as a scheduler gate: a question would hold a task just to wait, and the scheduler would learn a second gate kind.
- Keep `ExecuteApprovedTools` as an explicit barrier: needs a stored "released" fact and keeps two paths from a call to `Running`.

**Why this wins.** The session holds every fact a prompt shows, commands are the only way to change it, and each lifecycle allows only the states that can occur for that kind of call.

**Known limits**
- About 50 tests change and the golden fixtures are regenerated.
- There is no batch review for approvals: each decision is final and runs or denies that call at once.
- Approved calls start while the user is still answering their siblings from the same response. Previously nothing in a batch ran until the user confirmed.
- Calls approved by a rule start at once.
- Sessions written in earlier formats are unsupported.
- `question` is a special case in the call assembly.
- The shared panel (tabs, Review, note editor) is deferred to its own spec.
- With no confirm step, one unmodified keystroke on a focused approval surface is final. The shared-panel spec must therefore select a call by `ItemId` (never auto-advance a decision onto a call that has not been rendered), not take focus from the composer while the user is typing, and ignore modified keys.

## Open Questions

None blocking.
- Resolved in planning: the in-flight overlay and first-seen order live in `PromptOrder`.
- A "N more commands already allowed" line now costs little, since it is the count of shell calls in the same turn that ran `Ungated` (a rule permitted them when they were prepared). `Approved(Auto)` would miss them. The shared-panel spec can include it if wanted.

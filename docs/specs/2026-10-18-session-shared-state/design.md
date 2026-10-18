# Session as persistent shared state

## Problem
- The Agent shows the UI its work through two mechanisms: a `SessionSnapshot` event carrying a full `Session` clone, and about nine one-shot `AgentEvent` variants (`ToolProgress`, `ApprovalBatch`, `ModeChanged`, `SubmissionAccepted`, `SubmissionFailed`, `UserTurnsRestored`, `Question`, `Error`, `SessionEvent`). The UI therefore has two sources of truth and has to reconstruct edge-triggered state from events.
- `send_snapshot` deep-clones the whole Session on every streamed token, at 36 call sites.
- The Agent saves the Session inline at 30 `persist_*` call sites. Each is a synchronous write with fsyncs on the Agent's async task, so saving stalls the loop. Durability checkpoints (the Execution Gate, "accepted means stored", clone-persist-swap for approvals and rules) couple every state change to a disk write.
- Affects: the user, who sees streaming slow down as a Session grows; and maintainers, who must keep the event stream and the Session in step.
- Today: all of it is carried by `AgentEvent` (`src/agent/protocol.rs`) and the `persist_*` helpers in `src/agent/loop_task.rs`.

## Scope
- **In scope:**
  - The Session becomes persistent immutable data. Every field is O(1) to clone.
  - The Agent publishes its Session to the UI through a `watch` channel. All state the UI shows comes from the published Session.
  - `AgentEvent`, `QuestionEvent`, `UiMsg::Agent`, `SessionEvent` wrapping and the child snapshot coalescing are deleted.
  - Saving moves to a best-effort, self-pacing background loop with a save on Drop.
  - `SessionStore::write` is simplified (temp file and rename; no fsync, no lock).
  - Child Sessions are nested by value in the root Session.
  - SIGHUP and SIGTERM become `Command::Shutdown`.
- **Out of scope:**
  - The Provider layer.
  - Compaction.
  - Changing the on-disk Session Record format.
  - Cross-process locking (two Miso processes resuming the same Session).
  - Turning the Agent loop into a single reducer.
  - The UI to Agent direction: `Command` is unchanged.

## User Stories
- **US-1 (must). Streaming stays smooth on long sessions.**
  - Given a Session with 300 turns, when the model streams a reply, then the Agent never deep-clones the whole Session per token; a publish copies only the changed nodes.
  - Given streaming in progress, the UI renders the newest text within one frame (about 16ms) of the Agent publishing it.
- **US-2 (must). Everything visible comes from one Session.**
  - Given a running tool, its live output, the approval prompt, the question, the current mode and the last error are all read from the published Session. Nothing reaches the UI by another route.
  - Given the UI misses intermediate versions between frames, it still shows the correct current state: no lost prompt and no question mounted twice.
  - Given I submit text, the composer clears or unlocks based on the submission outcome recorded in the Session.
- **US-3 (must). Saving never stalls the Agent.**
  - The Agent loop never waits on a disk write.
  - Given a burst of changes, writes are coalesced: the next save starts when the previous one finishes and covers everything published meanwhile.
  - A failed save is logged and retried on the next change. The Agent keeps working.
- **US-4 (must). Close, quit and crash keep my work.**
  - On `/exit`, SIGTERM, SIGHUP (terminal closed) or a panic in an Agent loop, each loop saves its last published Session.
  - After a kill -9, at most the save in flight is lost. On resume, startup recovery marks in-flight work as interrupted.
- **US-5 (must). Subagents stay visible.**
  - The Agents picker, the child viewport and the inspector read child Sessions nested in the root Session.
  - Each child Session is still saved to its own record.
- **US-6 (should). The Session file format does not change.**
  - Existing `miso-session-v3` records load, and the golden fixtures in `src/session_store/fixtures/` pass without edits.
  - Live-only state (tool progress, approval batch, question, submission outcome, error, preparation failures, children) is never written to a Session Record.

## Constraints
- ADR-0003: parse at the boundary, make impossible states impossible, test behaviour at the edges. Live-only state sits in one `#[serde(skip)]` field, so the type shows what is not durable.
- ADR-0008: the Agent never imports `crate::ui`, and the UI never imports providers. The UI reaches the Agent only through `Command` (sending) and `SessionView` (reading). `SessionView` therefore lives with the Agent (`src/agent/`); the UI only holds it. ADR-0008's `AgentEvent` contract and its sentence "The UI holds a projection of the Session, never the Session itself" are superseded by this design.
- ADR-0009: the inline viewport commits stable lines to native scrollback once, tracked by a commit boundary and line watermark. This design must not break it.
- ADR-0002: Session Records have private permissions.
- The Elm-style UI loop (`UiMsg` to `update` to `view`) stays. Only the source of Agent state changes.
- File size is a signal (ADR-0003). `loop_task.rs` is already about 3,400 lines, and this change should shrink it, not grow it.

## Context
- **Wiring.** `MisoApp::run` (`src/app.rs:108`) creates an unbounded `Command` channel and a bounded (64) `AgentEvent` channel. It spawns the Agent task and runs the UI on a blocking thread.
- **UI loop.** `run_loop` (`src/ui/realm/model.rs:2810`) drains events, drains background messages, ticks tui-realm (16ms poll) and redraws when the `redraw` flag is set. When idle it draws about 4 times a second.
- **Agent loop.** `run_agent_loop` (`src/agent/loop_task.rs:719`) is a `tokio::select!` over commands, provider events, scheduler events, child events and questions. State changes go through the Session mutators and reducers (`scheduler_reducer.rs`).
- **Session shape.** `Session` (`src/agent/types/mod.rs:85`) holds `kind`, `id`, `todos: Vec`, `turns: Vec<Turn>`, `pending_restorations: Vec`, and two `#[serde(skip)]` fields, `settings` and `accumulation`. Streamed text is appended with `String::push_str` into the last `Item` of the last Streaming assistant turn. `durable_snapshot()` (`mod.rs:456`) drops streamed text from Streaming turns, and its only caller is `SessionRuntime::persist`.
- **Persistence.** `SessionRuntime::persist` calls `SessionStore::write` (`src/session_store.rs:149`): pretty JSON, temp file, file fsync, rename, directory fsync, run synchronously on the async task. Children are written to `<project>/<root>/children/<child>.json` by their own loops.
- **State that lives outside the Session today.** The active mode id (`ModeState`, `loop_task.rs:688`), the approval batch (derived by `ToolCallAssembly::approval_batch`, `loop_task.rs:3149`, and diffed against a local `displayed_batch`), the pending question (`QuestionService`, `question.rs:281`), tool progress (stored by the UI in `Model.shell_output`), submission outcomes (correlated by `SubmissionId`), and the last error.
- **Existing guarantees that this design drops.** The Execution Gate waits for a durable Running checkpoint (`scheduler_reducer.rs:118`, pinned by `loop_task/tests.rs:1067`). A submission is "accepted" only after it is stored (`loop_task.rs:1800`). Approvals and shell rules are changed on a clone, stored, then swapped (`loop_task.rs:1474,1636`). The snapshot never gets ahead of the durable checkpoint (`loop_task/tests.rs:307`). They are recorded in `src/agent/CONTEXT.md:35-38,202`.
- **Startup recovery** (`recover_startup_session`, `recover_children`, `session_runtime.rs:135-220`) already repairs in-flight work on resume, and is reused unchanged.
- **Reference model.** Om and Reagent: one persistent immutable value as the source of truth; the view is a pure function of it; reference equality is the change check.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Turn and Item storage | `Vec<Turn>`, `Vec<Item>` in `src/agent/types/mod.rs:85-97`; accessors return `&[T]` | modify (`imbl::Vector<Arc<..>>`) | US-1: cheap snapshots |
| Streaming text | `String::push_str` on the last item (`mod.rs:841-887`) | modify (`Text`, an append-only `imbl::Vector<Arc<str>>` that serializes as one string) | US-1: an append must not copy the whole reply |
| Agent to UI transport | `mpsc<AgentEvent>` capacity 64; `send_snapshot` at 36 sites | delete (replaced by `watch<Session>`) | US-1, US-2 |
| Disconnect detection | `event_tx.closed()` arms in biased selects (`loop_task.rs:974,1090,1163,2037`) | modify (`LiveSession::closed()`) | The Agent still exits when the UI goes away |
| Tool progress | `try_send` (`scheduler_reducer.rs:179`), kept in the UI's `shell_output` map (`model.rs:462`) | modify (latest progress in `LiveState`, pruned when the tool settles) | US-2: live shell output |
| Approval batch | Derived by `ToolCallAssembly::approval_batch`, diffed via `displayed_batch`, sent as an event | modify (the same function writes `live.approval`) | US-2 |
| Mode | `ModeState.active_id` in the loop, event `ModeChanged` | modify (`live.mode`) | US-2 |
| Submission result | `SubmissionAccepted` / `SubmissionFailed` events correlated by `SubmissionId` | modify (`live.submission`, keyed by id) | US-2: composer clear or unlock; built-ins |
| Restorations | `pending_restorations` plus `Command::AcknowledgeRestoration`; the UI deduplicates | reuse (preparation failures move to `live.preparation_failures`) | US-2 |
| Questions | `QuestionService.pending` plus permit-gated delivery (`question.rs:281,400`) | modify (`live.question`) | US-2 |
| Errors | `send_error` at 19 sites, shown until the next snapshot overwrites it | modify (`live.error`, cleared on the next submit) | US-2 |
| Saving | Sync fsync on the async task: 20 `persist_required`, 10 `persist_boundary`, `persist_completed_outcome` retrying forever | delete (replaced by the `LiveSession` saver loop and save on Drop) | US-3, US-4 |
| Ordering guarantees | Execution Gate checkpoint, clone-persist-swap, accepted means stored | delete | Best-effort saving |
| Startup recovery | `recover_startup_session`, `recover_children` (`session_runtime.rs:135-220`) | reuse | US-4 |
| Child Sessions | Separate records; events wrapped in `SessionEvent`; 250ms coalescing (`subagents.rs:489`) | modify (nested by value in `live.children`; wrapping and coalescing deleted) | US-5 |
| UI snapshot use | `latest_session: Option<Session>`; whole re-projection per snapshot; `render_cache` keyed on width, theme, tick | modify (per-turn cache keyed by `Arc::ptr_eq`) | US-1: render every frame |
| Scrollback commit | `CommitBoundary` plus line watermark (`projection/commit.rs:414`); already state-based | reuse | ADR-0009 |
| tui-realm user event type | `Application<Id, UiMsg, AgentEvent>`; no component handles `Event::User` | modify (`NoUserEvent`) | Delete `AgentEvent` |
| Signals | None; Ctrl-C arrives as a raw-mode key | new (SIGHUP, SIGTERM to `Command::Shutdown`) | US-4 |
| Session Store write | Pretty JSON, temp file, two fsyncs, permission repair | modify (compact JSON, temp file, rename; no fsync or lock) | US-3 |

## Architecture

**Layers.** `Session` is the Entity. `SessionStore` is the Repository, unchanged apart from its simplified write. `LiveSession` is the one new deep module. The Agent loop stays the imperative shell; its logic lives in the Session mutators and reducers.

```
         Command (mpsc, unchanged)
 UI ────────────────────────────────▶ Agent loop (root)
 ▲                                     │ mutates through LiveSession::update
 │ view.observe() each frame           ▼
 └──────── watch<Session> ◀──────── LiveSession ──▶ saver loop ──▶ SessionStore
                                       ▲
                          child loops publish their own watch;
                          the root swaps each child's Session into live.children
```

### `LiveSession` (`src/agent/live_session.rs`, renamed from `session_runtime.rs`)

```rust
impl LiveSession {
    pub fn start(store: SessionStore, mode: StartupSessionMode)
        -> Result<(LiveSession, SessionView), LiveSessionError>;     // load and recover, as today
    pub fn session(&self) -> &Session;
    pub fn update<R>(&mut self, f: impl FnOnce(&mut Session) -> R) -> R; // mutate, then publish
    pub fn begin_new_session(&mut self, settings: CallSettings);         // /clear
    pub async fn closed(&self);                                          // every SessionView dropped
}
impl Drop for LiveSession { /* best-effort save of the last published Session */ }

pub struct SessionView(watch::Receiver<Session>);
impl SessionView {
    pub fn observe(&self) -> Session;   // latest published Session; an O(1) clone
    pub fn is_closed(&self) -> bool;    // the Agent's LiveSession is gone
}
```

- **Depth.** `LiveSession` hides the watch channel, publishing, the saver task, durable stripping (`durable_snapshot`), record metadata (`created_at`, `branch`) and startup recovery. The loop calls `update`, and it cannot forget to publish because every mutation goes through it. This replaces 36 `send_snapshot` calls and 30 `persist_*` calls with one call.
- **Seam.** `LiveSession` is tested through its public interface with a fake `SessionStore` and `tokio::time::pause`. The Agent loop is tested by sending `Command`s with a fake provider and asserting on `view.observe()`.
- **Children.** Each child loop has its own `LiveSession`, which saves to its own record (`<project>/<root>/children/<child>.json`). The root swaps each child's latest published Session into `live.children` with `update`. The root's serialization skips `live`, so children are written only by their own loops.
- **Placement.** `SessionView` is defined beside `LiveSession` in `src/agent/`. The UI imports it from the Agent module, which respects the ADR-0008 dependency direction (the UI may use Agent types; the Agent never imports the UI).

### Saver (`src/agent/live_session/saver.rs`, private)

A self-pacing loop, with no timer and no tuning constant:

```
loop {
    view.changed().await;                         // wake on any publish
    let session = view.observe();
    if session.durable_eq(&last_saved) { continue; }          // pointer-equality check
    spawn_blocking(|| store.write(&record_of(&session))).await; // changes published meanwhile coalesce
    last_saved = session;
}
```

- `durable_eq` compares only the durable fields, by pointer (`imbl::Vector::ptr_eq`, `Arc::ptr_eq`). Text deltas, tool progress and other live-state publishes wake the loop and return immediately, so a real write happens only at a durable transition (a turn appended, a tool state change, a turn finalised, a rule change).
- Failures are logged with `tracing::warn!` and retried on the next change. They are not returned to the Agent.
- A single `spawn_blocking` wraps the synchronous `SessionStore::write`. `tokio::fs` would add one hop per syscall for no benefit, because tokio runs file operations on the same blocking pool.
- Drop of `LiveSession` saves the last published Session. That covers shutdown, close and panic unwinding. A half-changed working copy is never saved, because `update` publishes only after the closure returns.

### `SessionStore::write`

```rust
let tmp = path.with_extension("json.tmp");
fs::write(&tmp, serde_json::to_vec(record)?)?;   // compact JSON
fs::rename(&tmp, &path)?;                        // atomic replace
```

- No fsync, no lock, no pretty-printing. A crash of the process mid-save leaves the old record intact, because the rename is atomic. Data already written sits in the OS page cache and survives a process crash.
- Kept: private directory and file modes (ADR-0002), set when the directory is created; the symlink rejection.
- On-disk layout is unchanged: `<project>/<root>.json` and `<project>/<root>/children/<child>.json`.

### Persistent data rule
Every `Session` field is O(1) to clone, so publishing after every change is cheap and an append never copies a whole reply. A test clones a 300-turn Session in a loop under a time budget, so a future `Vec` or `String` field is caught.

### UI
- Each frame: `let session = self.view.observe(); self.render(&session);`. There is no change signal and no diff. Ratatui's buffer diff handles terminal output.
- UI-local state is keyed by the ids the Session carries, so skipped intermediate versions cannot lose or duplicate anything:
  - the question draft by `QuestionId`, discarded when `live.question` has a different id;
  - approval focus and confirmation by tool item ids;
  - `awaiting: Option<SubmissionId>`: when `live.submission.id` equals it, act once (clear the composer, open the picker, exit), then set it to `None`.
- Derived directly from the Session with no UI state: the mode line, transcript, tool progress, todos, the Agents picker and viewport (from `live.children`), restorations (`pending_restorations` plus `Command::AcknowledgeRestoration`), and the error.
- A new session is detected by comparing `session.id()` with the last id the UI saw, as today (`model.rs:979`).
- **Render cache.** A per-turn cache keyed by `Arc::ptr_eq` replaces the whole-session `render_cache` (`model.rs:466`). Finished turns are never re-projected; only the in-flight turn is. The thinking spinner stays on the 250ms tick, so a Running reasoning item does not force a re-projection every frame.
- **Disconnect.** `view.is_closed()` replaces the disconnected branch of `drain_agent_events`.
- tui-realm's user event type becomes `NoUserEvent`. `UiMsg::Agent` and `agent_events.rs` are deleted.

### Terminology
Resolved here and recorded in the glossary in a later step (this skill does not edit `CONTEXT.md`):
- **Live Session**: the single writable instance of a Session during a run, held by the Agent loop that owns it. Every change is published to the UI and saved to the Session Store in the background. _Avoid_: session runtime, session service.
- **Session View**: read-only access to the published Session, held by the UI. _Avoid_: session projection, which is the rendered form.
- **Session**: now the conversation plus its live state, written only by the Agent; the UI only reads it. Only its durable part goes into a Session Record. This redefines "durable conversation context" in `CONTEXT.md`.

## API Design
- **Agent to UI.** One published value, `Session`, read through `SessionView::observe()`. There are no events.
- **UI to Agent.** `Command` is unchanged, including `SessionCommand` for children and `AcknowledgeRestoration`. The UI never writes to the Session.
- **Removed.** `AgentEvent`, `QuestionEvent`, `UiMsg::Agent`, `AgentEventSource` and `AgentEventReceiver`, `SessionEvent` wrapping, and the child 250ms snapshot coalescing.
- **Kept in `protocol.rs`.** `Command` and the shared value types that now live inside the Session: `SubmissionId`, `AcceptedSubmission`, `QuestionId`, `ApprovalBatch`, `AgentError`, `PreparationFailure`.
- **Signals.** `MisoApp` maps SIGHUP and SIGTERM to `Command::Shutdown`.
- **Errors.** The Agent records an error with `update(|s| s.set_error(..))`. The UI shows `live.error`, and the Agent clears it on the next submit. There is no sequence number.

## Data Model
`Session` after this change (the unchanged fields `kind`, `id`, `settings` and `accumulation` keep their types except as noted):

| Field | Before | After |
|---|---|---|
| `kind` | `Root { shell: ShellRules(Vec) }` or `Delegated(Box<..>)` | `ShellRules(imbl::Vector<PermissionRule>)`; `Delegated(Arc<..>)` |
| `todos` | `Vec<TodoItem>` | `imbl::Vector<TodoItem>` |
| `turns` | `Vec<Turn>` | `imbl::Vector<Arc<Turn>>` |
| `AssistantTurn.items`, `UserTurn.items`, `UserTurn.tool_items` | `Vec` | `imbl::Vector<Arc<..>>` |
| `ResponseItem.text`, `ReasoningItem.summary` | `String` | `Text` (append-only `imbl::Vector<Arc<str>>`, serialized as one string) |
| `pending_restorations` | `Vec` | `imbl::Vector` |
| `settings.model` | `String` | `Arc<str>` |
| `live` (new, `#[serde(skip)]`) | none | `LiveState` |

```rust
// src/agent/types/live.rs
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveState {
    mode: Arc<str>,                                       // was ModeState.active_id
    tool_progress: imbl::HashMap<ItemId, Arc<ToolProgress>>, // pruned when the tool settles
    approval: Option<Arc<ApprovalBatch>>,                 // written from ToolCallAssembly::approval_batch()
    question: Option<Arc<PendingQuestion>>,               // head of QuestionService's queue
    submission: Option<Arc<SubmissionOutcome>>,           // { id: SubmissionId, result: Result<AcceptedSubmission, AgentError> }
    error: Option<Arc<AgentError>>,                       // cleared on the next submit
    preparation_failures: imbl::Vector<PreparationFailure>, // goes with pending_restorations
    children: imbl::OrdMap<Uuid, Session>,                // root only, in launch order
}
pub struct PendingQuestion { id: QuestionId, request: ValidatedQuestionRequest, failure: Option<AgentError> }
```

- **Immutable replace.** `Option<Arc<..>>` fields are replaced whole, never edited in place.
- **Pruning.** `tool_progress` entries are removed when their tool settles, which matches today's `retain` in `apply_session_snapshot`. The UI then renders the final result from the `ToolItem`.
- **Migration.** None. `imbl` serializes as a sequence and `Text` as one string, so `miso-session-v3` is byte-compatible. `live` is never written, and starts as `Default` on load and on recovery.
- **Equality.** `Session: PartialEq` now includes `live`. Tests that compare a loaded Session with a live one compare `durable_snapshot()` instead.
- **Slice access.** Accessors return iterators or `imbl` references, not `&[T]`. Roughly 400 call sites use slice APIs, mostly in tests. Most port directly (`imbl::Vector` supports indexing, `.last()`, `.len()` and reverse iteration). The range slice at `loop_task.rs:1390` and the slice patterns in tests (`types/tests.rs:906,1528`, `loop_task/tests.rs:1231`) are rewritten.

### Phasing (Approach A: vertical slices, green after every step)
1. **Session snapshots through the watch.** Add `imbl`, the persistent-data Session, `LiveSession` publishing and `SessionView`. The UI reads the Session from the view. All other `AgentEvent` variants still flow.
2. **One slice per event variant**, in order: Mode, Error, ToolProgress, Submission, Restorations, Question, ApprovalBatch. Each slice adds the `LiveState` field, derives it in the UI, and deletes the variant with its tests.
3. **Saver swap.** Add the self-pacing saver and the save on Drop, simplify `SessionStore::write`, and delete the `persist_*` helpers. Delete the tests pinned to the dropped guarantees on purpose (`loop_task/tests.rs:307,1067`, the persist-failure tests in `submission_tests.rs` and `materialization.rs`).
4. **Children and cleanup.** Nest child Sessions in `live.children`, delete `SessionEvent` wrapping and the 250ms coalescing, delete `AgentEvent` and the event channel, move tui-realm to `NoUserEvent`, and add the signal handlers.

## Trade-offs
- **Alternatives considered:**
  - Keep `AgentEvent` and only make snapshots cheap (an `imbl`-backed snapshot plus a background saver). Rejected: it leaves two sources of truth and the edge-triggered logic in the UI.
  - A shared `RwLock<Session>`. Rejected: readers and writers block each other, and a panic mid-write leaves a half-changed Session visible to the UI and the saver.
  - `Vec<Arc<Turn>>` with `Arc::make_mut`. Rejected: still deep-copies inside each node; `imbl` shares structure at every level.
  - Durability checkpoints with a flush barrier. Rejected: they couple every state change to a disk write, and best-effort saving was chosen.
  - A change-list `SessionView` (`Observation { changes }`). Rejected: it rebuilds `AgentEvent` by diffing frames.
  - A global panic hook for saving. Rejected: it can fire while a write is in progress, and it duplicates the per-loop save on Drop.
  - A debounce timer (250ms). Rejected: the number was arbitrary; the self-pacing loop paces itself by the cost of a save.
  - fsync and a lock file on each save. Rejected: fsync protects only against kernel crash and power loss, and a lock covers only the cross-process case, which is out of scope.
  - Plain `fs::write` without the temp file. Rejected: a crash mid-write truncates the record and the whole Session can no longer be resumed; the rename costs one line.
- **Why this approach wins:** one source of truth, a view that is a pure function of the Session, constant-cost publishing, and one deep module that owns publishing, saving and recovery.
- **Known limitations, accepted on purpose** (to be recorded in ADR-0011):
  1. Saving is best effort. A kill -9 or OOM kill loses at most the save in flight, and a tool may have run without its Running state on disk. After resume, recovery marks it interrupted, but its side effect (such as an `rm`) has already happened and the model cannot see that.
  2. "Accepted" no longer means "stored". A submission can be accepted and then lost by a hard crash.
  3. Power loss or a kernel crash may revert a Session to an older version, because there is no fsync.
  4. The UI sees only the latest value. Everything it acts on is keyed by id, so this is safe.
  5. The tests pinned to the dropped guarantees are deleted on purpose.
  6. Test churn: about 74 Agent tests and about 100 UI tests match on non-snapshot events, and about 400 sites use slice access. The phasing spreads this over the slices.
  7. `imbl` costs a dependency, chunk memory overhead and some rewrites of range slices and slice patterns.

## Open Questions
- **Cross-process locking.** Two Miso processes that resume the same Session would overwrite each other's record. This was out of scope here; it needs its own decision (lock file, or refuse to open a Session another process holds).
- **Text type ergonomics.** Callers of `Text` (the UI's wrapping code takes `&str`) either concatenate at render time, which is cheap with the per-turn cache, or use a chunk-aware wrapper. Choose when the first slice that touches streaming text is implemented.

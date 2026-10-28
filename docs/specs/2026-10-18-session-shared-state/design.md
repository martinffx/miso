# Session as persistent shared state

## Problem
- The Agent shows the UI its work through two mechanisms: a `SessionSnapshot` event carrying a full `Session` clone, and about ten one-shot `AgentEvent` variants (`ToolProgress`, `ModeChanged`, `SubmissionAccepted`, `SubmissionFailed`, `UserTurnsRestored`, `Question` (now only `QuestionEvent::Failed`), `DecisionRejected`, `RememberRules`, `Error`, and the `SessionEvent` wrapper). Waiting approvals and questions are already read from the Session snapshot (`Session::awaiting_approvals`, `asked_questions`), so only part of the UI is event-driven. The UI still has two sources of truth and has to reconstruct edge-triggered state from events.
- `send_snapshot` deep-clones the whole Session on every streamed token, at 36 call sites.
- The Agent saves the Session inline at 33 `persist_*` call sites. Each is a synchronous write with fsyncs on the Agent's async task, so saving stalls the loop. Durability checkpoints (the Execution Gate, "accepted means stored", clone-persist-swap for approvals and rules) couple every state change to a disk write.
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
  - Given a running tool, its live output, the current mode, the last error, a rejected decision and a failed question reply are all read from the published Session. Waiting approvals and questions are derived from it as they are today (`awaiting_approvals`, `asked_questions`). Nothing reaches the UI by another route.
  - Given the UI misses intermediate versions between frames, it still shows the correct current state: no lost prompt and no rejection applied twice.
  - Given I submit text, the composer clears or unlocks based on the submission outcome recorded in the Session.
- **US-3 (must). Saving never stalls the Agent.**
  - The Agent loop never waits on a disk write.
  - Given a burst of changes, writes are coalesced: the next save starts when the previous one finishes and covers everything published meanwhile.
  - A failed save is logged and retried on the next change. The Agent keeps working.
- **US-4 (must). Close, quit and crash keep my work.**
  - On `/exit`, SIGTERM, SIGHUP (terminal closed) or a panic in an Agent loop, each loop saves its last published Session.
  - After a kill -9, at most the save in flight is lost. On resume, startup recovery repairs in-flight work: a tool whose Running state was saved recovers as Interrupted, and one whose Running state was not yet saved recovers as Cancelled.
  - `/clear` saves the outgoing Session's final state before switching, and a root Session with no turns is never written as a new record, so `--continue` never resumes an empty Session; an existing record may be overwritten to hold Pending Restorations until the UI acknowledges them, then it is removed ([ADR-0012](../../adr/0012-change-detection-by-structural-sharing.md)).
- **US-5 (must). Subagents stay visible.**
  - The Agents picker, the child viewport and the inspector read child Sessions nested in the root Session.
  - Each child Session is still saved to its own record.
- **US-6 (should). The Session file format does not change.**
  - Existing `miso-session-v4` records load, and the golden fixtures in `src/session_store/fixtures/` pass without edits.
  - Live-only state (mode, tool progress, submission outcome, error, prompt failures, preparation failures, children) is never written to a Session Record. Approvals and questions are durable tool lifecycles and keep being written.

## Constraints
- ADR-0003: parse at the boundary, make impossible states impossible, test behaviour at the edges. Live-only state sits in one `#[serde(skip)]` field, so the type shows what is not durable.
- ADR-0008: the Agent never imports `crate::ui`, and the UI never imports providers. The UI reaches the Agent only through `Command` (sending) and `SessionView` (reading). `SessionView` therefore lives with the Agent (`src/agent/`); the UI only holds it. ADR-0008's `AgentEvent` contract and its sentence "The UI holds a projection of the Session, never the Session itself" are superseded by this design.
- ADR-0009: the inline viewport commits stable lines to native scrollback once, tracked by a commit boundary and line watermark. This design must not break it.
- ADR-0002: Session Records have private permissions.
- The Elm-style UI loop (`UiMsg` to `update` to `view`) stays. Only the source of Agent state changes.
- File size is a signal (ADR-0003). `loop_task.rs` is already about 3,500 lines, and this change should shrink it, not grow it.

## Context
- **Wiring.** `MisoApp::run` (`src/app.rs:108`) creates an unbounded `Command` channel and a bounded (64) `AgentEvent` channel. It spawns the Agent task and runs the UI on a blocking thread.
- **UI loop.** `run_loop` (`src/ui/realm/model.rs:3008`) drains events, drains background messages, ticks tui-realm (16ms poll) and redraws when the `redraw` flag is set. When idle it draws about 4 times a second.
- **Agent loop.** `run_agent_loop` (`src/agent/loop_task.rs:665`) is a `tokio::select!` over commands, provider events, scheduler events and child events. State changes go through the Session mutators and reducers (`scheduler_reducer.rs`).
- **Session shape.** `Session` (`src/agent/types/mod.rs:85`) holds `kind`, `id`, `todos: Vec`, `turns: Vec<Turn>`, `pending_restorations: Vec`, and two `#[serde(skip)]` fields, `settings` and `accumulation`. Streamed text is appended with `String::push_str` into the last `Item` of the last Streaming assistant turn. `durable_snapshot()` (`mod.rs:456`) drops streamed text from Streaming turns, and its only caller is `SessionRuntime::persist`.
- **Persistence.** `SessionRuntime::persist` calls `SessionStore::write` (`src/session_store.rs:149`): pretty JSON, temp file, file fsync, rename, directory fsync, run synchronously on the async task. Children are written to `<project>/<root>/children/<child>.json` by their own loops.
- **State that lives outside the Session today.** The active mode id (`ModeState`, `loop_task.rs:633`), tool progress (stored by the UI in `Model.shell_output`), submission outcomes (correlated by `SubmissionId`), the last error, preparation failures, decision rejections (`DecisionRejected`) and question failures (`QuestionEvent::Failed`). Approvals and questions are already Session state: durable tool lifecycles (`AwaitingApproval`, `Asked`), read with `Session::awaiting_approvals()` and `asked_questions()` and turned into prompts by `waiting_sessions` and `PromptQueue` (`ui/realm/prompts.rs`).
- **Existing guarantees that this design drops.** The Execution Gate waits for a durable Running checkpoint (`scheduler_reducer.rs:120-131`, pinned by `loop_task/tests.rs:1067`). A submission is "accepted" only after it is stored (`enqueue_user_message`). Approvals, question answers and shell rules are changed on a clone, stored, then swapped and released (`decide_tool_calls` `loop_task.rs:1421-1523`, `answer_question` `:1558-1592`, `apply_session_rule_change` `:1797-1817`, `recheck_waiting_approvals` `:1700`, and the todo candidate in `scheduler_reducer.rs:147-170`). The snapshot never gets ahead of the durable checkpoint (`loop_task/tests.rs:307`). They are recorded in `src/agent/CONTEXT.md:35-38,213-214` and in ADR-0001 ("Approval is persisted before execution"), both of which this change amends. Line references in this paragraph are re-verified when the tasks that delete them are implemented. One ordering is kept: a child's first record is written, and awaited, before the root receives its receipt (`subagents.rs:439`, tested at `tools/subagent.rs:343`), so a root never holds a child id with no record behind it.
- **Startup recovery** (`recover_startup_session`, `recover_children`, `session_runtime.rs:135-220`) already repairs in-flight work on resume, and is reused unchanged. It reports a tool as Interrupted only if the saved item was Running (`ToolItem::cancel`, `tool_item.rs:507`); otherwise it reports Cancelled. A tool that ran in the few milliseconds before its Running state was saved therefore reads as Cancelled after a crash.
- **Reference model.** Om and Reagent: one persistent immutable value as the source of truth; the view is a pure function of it; reference equality is the change check.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Turn and Item storage | `Vec<Turn>`, `Vec<Item>` in `src/agent/types/mod.rs:85-97`; accessors return `&[T]` | modify (`imbl::Vector<Arc<..>>`) | US-1: cheap snapshots |
| Streaming text | `String::push_str` on the last item (`mod.rs:841-887`) | modify (`Text`, an append-only `imbl::Vector<Arc<str>>` that serializes as one string) | US-1: an append must not copy the whole reply |
| Agent to UI transport | `mpsc<AgentEvent>` capacity 64; `send_snapshot` at 36 sites | delete (replaced by `watch<Session>`) | US-1, US-2 |
| Disconnect detection | `event_tx.closed()` arms in biased selects (`loop_task.rs:974,1090,1163,2037`) | modify (`LiveSession::closed()`, which counts only UI-held views) | The Agent still exits when the UI goes away |
| Tool progress | `try_send` (`scheduler_reducer.rs:179`), kept in the UI's `shell_output` map (`model.rs:492`) | modify (latest progress in `LiveState`, pruned when the tool settles) | US-2: live shell output |
| Approvals | Already Session state: `ToolItemLifecycle::AwaitingApproval`, read by `Session::awaiting_approvals()`; the UI derives prompts with `waiting_sessions` and `PromptQueue` (`ui/realm/prompts.rs`); decisions go back as `Command::ToolApproval { decision }` | reuse | US-2 |
| Mode | `ModeState.active_id` in the loop, event `ModeChanged` | modify (the loop's `ModeState` stays the authority; `live.mode` is a copy published with every update) | US-2 |
| Submission result | `SubmissionAccepted` / `SubmissionFailed` events correlated by `SubmissionId` | modify (`live.submission`, keyed by id) | US-2: composer clear or unlock; built-ins |
| Restorations | `pending_restorations` plus `Command::AcknowledgeRestoration`; the UI deduplicates | reuse (preparation failures move to `live.preparation_failures`) | US-2 |
| Questions | Already Session state: `QuestionLifecycle::Asked`, read by `Session::asked_questions()`, which re-parses the question JSON on every call; several questions can wait at once | reuse; cache the parse on the tool item | US-1, US-2 |
| Errors | `send_error` at 18 sites, shown until the next snapshot overwrites it | modify (`live.error`, cleared on the next submit) | US-2 |
| Decision rejections | `AgentEvent::DecisionRejected` (also built by the root for a child, `root_subagents.rs:212-241`); the UI reopens the prompt through `PromptQueue::reject` | modify (`live.prompt_failures`, keyed by session id and tool item id; `DecisionRejection::SaveFailed` is deleted) | US-2 |
| Question failures | `QuestionEvent::Failed`, applied by `fail_question` | modify (same `live.prompt_failures` slot) | US-2 |
| Remember rules (child to root) | `AgentEvent::RememberRules`, consumed by the root and never shown to the UI | modify (an internal child-to-coordinator signal, not an `AgentEvent`) | US-5 |
| Saving | Sync fsync on the async task: 20 `persist_required`, 11 `persist_boundary`, 2 `persist_completed_outcome` (retrying forever) | delete (replaced by the `LiveSession` saver loop and save on Drop) | US-3, US-4 |
| Ordering guarantees | Execution Gate checkpoint, clone-persist-swap, accepted means stored | delete | Best-effort saving |
| Startup recovery | `recover_startup_session`, `recover_children` (`session_runtime.rs:135-220`) | reuse | US-4 |
| Child Sessions | Separate records; events wrapped in `SessionEvent`; 250ms coalescing (`subagents.rs:489`) | modify (nested by value in `live.children`, in launch order; wrapping and coalescing deleted) | US-5 |
| UI snapshot use | `latest_session: Option<Session>`; whole re-projection per snapshot; `render_cache` keyed on width, theme, tick | modify (per-turn cache keyed by `Arc::ptr_eq`) | US-1: render every frame |
| Scrollback commit | `CommitBoundary` plus line watermark (`projection/commit.rs:414`); already state-based | reuse | ADR-0009 |
| tui-realm user event type | `Application<Id, UiMsg, AgentEvent>`; no component handles `Event::User` | modify (`NoUserEvent`) | Delete `AgentEvent` |
| Signals | None; Ctrl-C arrives as a raw-mode key | new (SIGHUP, SIGTERM to `Command::Shutdown`) | US-4 |
| Session Store write | Pretty JSON, temp file, two fsyncs, permission repair | modify (compact JSON, `NamedTempFile`, rename; the two fsyncs removed; no lock) | US-3 |

## Architecture

**Layers.** `Session` is the Entity. `SessionStore` is the Repository, unchanged apart from its simplified write. `LiveSession` is the one new deep module. The Agent loop stays the imperative shell; its logic lives in the Session mutators and reducers.

```
         Command (mpsc, unchanged)
 UI ────────────────────────────────▶ Agent loop (root)
 ▲                                     │ mutates through LiveSession::update
 │ view.observe() each frame           ▼
 └──────── watch<Session> ◀──────── LiveSession ──private watch──▶ saver ──▶ SessionStore
                                       ▲
                          child loops publish their own watch;
                          the root swaps each child's Session into live.children
```

### `LiveSession` (`src/agent/live_session.rs`, renamed from `session_runtime.rs`)

```rust
impl LiveSession {
    pub fn start(store: SessionStore, mode: StartupSessionMode)
        -> Result<(LiveSession, SessionView), LiveSessionError>;     // root: load and recover, as today
    pub fn start_child(store: SessionStore, session: Session)
        -> Result<(LiveSession, SessionView), LiveSessionError>;     // child: first record written and awaited
    pub fn session(&self) -> &Session;
    pub fn update<R>(&mut self, f: impl FnOnce(&mut Session) -> R) -> R; // mutate, then publish
    pub fn begin_new_session(&mut self, settings: CallSettings);         // /clear: saves the outgoing Session first
    pub async fn closed(&self);                                          // every UI-held SessionView dropped
    #[doc(hidden)] pub async fn flush(&self);                            // test support: wait until the latest durable state is written
}
impl Drop for LiveSession { /* abort the saver, then write if dirty */ }

pub struct SessionView(watch::Receiver<Session>);
impl SessionView {
    pub fn observe(&self) -> Session;   // latest published Session; an O(1) clone
    pub async fn wait_for(&mut self, pred: impl FnMut(&Session) -> bool); // used by tests
    pub fn is_closed(&self) -> bool;    // the Agent's LiveSession is gone
}
```

- **Depth.** `LiveSession` hides the watch channel, publishing, the saver task, durable stripping (`durable_snapshot`), record metadata (`created_at`, `branch`) and startup recovery. The loop calls `update`, and it cannot forget to publish because every mutation goes through it. This replaces 36 `send_snapshot` calls and 30 `persist_*` calls with one call.
- **Seam.** `LiveSession` is tested through its public interface with a fake `SessionStore` and `tokio::time::pause`; tests that read the store call `flush()` first. The Agent loop is tested by sending `Command`s with a fake provider and asserting on `view.observe()`.
- **Children.** Each child loop has its own `LiveSession` (`start_child`), which writes its first record before the root receives its receipt and saves later changes to its own record (`<project>/<root>/children/<child>.json`). The root swaps each child's latest published Session into `live.children`, an `imbl::Vector<(Uuid, Session)>` in launch order, with `update`. The root's serialization skips `live`, so children are written only by their own loops.
- **Placement.** `SessionView` is defined beside `LiveSession` in `src/agent/`. The UI imports it from the Agent module, which respects the ADR-0008 dependency direction (the UI may use Agent types; the Agent never imports the UI).

### Saver (`src/agent/live_session/saver.rs`, private)

Owned by `LiveSession`: spawned in `start`, with its `JoinHandle` kept in the struct, so it runs exactly as long as the `LiveSession` does. `update` feeds it through a **private** `watch` channel, separate from the public one the UI holds. A saver receiver on the public channel would count as a view, and `closed()` would never complete.

A self-pacing loop, with no timer and no tuning constant:

```
loop {
    saver_rx.changed().await;                       // wake on any publish
    let session = saver_rx.borrow().clone();
    spawn_blocking(|| shared.lock().write_if_dirty(&session)).await;  // changes published meanwhile coalesce
}

// shared: Arc<Mutex<Saved { store, last_saved }>>, used by the loop and by Drop
fn write_if_dirty(&mut self, session: &Session) {
    if session.durable_eq(&self.last_saved) { return; }
    if session.is_root_without_turns() { return; }
    self.store.write(&record_of(session));          // failures are logged, not returned
    self.last_saved = session.clone();
}
```

- **One writer at a time.** The loop and Drop call the same `write_if_dirty` under the same lock, so two writes never interleave.
- **One definition of "durable".** `durable_eq` and the record builder share one function, `durable_parts`, which destructures `Session` exhaustively, so a new field is a compile error until it is handled. It compares finished turns element-wise by `Arc::ptr_eq` and ignores the non-tool items of a trailing Streaming turn, which is what `durable_snapshot` strips today. A container-level pointer check would fail on every delta, because each delta replaces the streaming turn and the `turns` vector. Text deltas, tool progress and other live-state publishes therefore wake the loop and return immediately, and a real write happens only at a durable transition (a turn appended, a tool state change, a turn finalised, a rule change).
- **No empty Sessions.** A root Session with no turns is never written as a new record, so `--continue`, which picks the newest `updated_at`, never lands on an empty Session. An existing record may be overwritten to hold Pending Restorations until the UI acknowledges them, then it is removed (ADR-0012).
- Failures are logged with `tracing::warn!` and retried on the next change. They are not returned to the Agent.
- A single `spawn_blocking` wraps the synchronous `SessionStore::write`. `tokio::fs` would add one hop per syscall for no benefit, because tokio runs file operations on the same blocking pool.
- **Drop.** `Drop` of `LiveSession` aborts the task, then calls `write_if_dirty` with the last published Session, synchronously. It does not rely on the task noticing the channel closed, because the process can exit before the task runs. That covers shutdown, close and panic unwinding. A half-changed working copy is never saved, because `update` publishes only after the closure returns.
- **`/clear`.** `begin_new_session` first calls `write_if_dirty` with the outgoing Session, so its last turn is never lost to the next publish.

### `SessionStore::write`

```rust
let mut tmp = NamedTempFile::new_in(parent)?;    // unique temp file, private (0600) mode
tmp.write_all(&serde_json::to_vec(record)?)?;    // compact JSON
tmp.persist(&path)?;                             // atomic replace
```

- Removed: the two `sync_all` calls (file and directory), pretty-printing and the permission repairs. No lock. A crash of the process mid-save leaves the old record intact, because the rename is atomic, and each write has its own temp file, so two writes cannot tear each other. Data already written sits in the OS page cache and survives a process crash.
- Kept: `NamedTempFile` (private mode, ADR-0002), the private directory mode set when the directory is created, and the symlink rejection.
- On-disk layout is unchanged: `<project>/<root>.json` and `<project>/<root>/children/<child>.json`.

### Persistent data rule
Every `Session` field is O(1) to clone, so publishing after every change is cheap and an append never copies a whole reply. Mutators reach the in-flight turn and item from the tail (`back_mut`, `get_mut`), never by iterating all turns, because `Arc::make_mut` on a shared node copies it. Two tests guard the rule:
- A pointer-stability test: after a text delta, a child-result import or a rule change, every untouched turn is the same `Arc` as before. It also catches a mutator that copies turns it only visits.
- An ignored baseline test that prints clone, clone-plus-append and write times for a 300-turn Session. It is recorded before the change, and `Text` is kept only if it beats the `String` baseline.

### UI
- Each frame: `let session = self.view.observe(); self.render(&session);`. There is no change signal and no diff. Ratatui's buffer diff handles terminal output.
- UI-local state is keyed by the ids the Session carries, so skipped intermediate versions cannot lose or duplicate anything:
  - the prompt state that exists today: `PromptQueue` (waiting order, and the `sent` overlay by `ItemId`), the question drafts by `QuestionId`, and the permission prompt's drafts and expanded rows by `ItemId`;
  - `awaiting: Option<SubmissionId>`: when `live.submission.id` equals it, act once (clear the composer, open the picker, exit), then set it to `None`.
- **Act on a slice only when its `Arc` pointer changes.** `Option<Arc<..>>` fields are replaced whole, so a pointer change is a free change signal. A value the UI already handled (a decision rejection or question failure, before the user tries again) is not applied twice.
- **Do work only when the Session changed.** `update` publishes only when the Session changed, judged by sameness (`Same::same`, see ADR-0012), so a no-op update wakes nothing. The UI still draws every frame, but runs `apply_session_snapshot` (a full re-projection, the todo reset and the prompt rebuild) and `refresh_prompts` only when the observed Session is not the same as the last one applied, because `asked_questions()` and `waiting_sessions` are not free at 60 frames a second. `refresh_prompts` keeps its `AppliedPrompt` equality short-circuit, and the prompt panel keeps disarming only when its selection moves: its "arm after the whole command was drawn and keys paused" rule depends on frames being drawn, not on snapshots. The panels keep using `Model.clock`.
- **Ordering while events still exist (phases 1 to 4).** Each loop iteration drains events into a buffer, calls `observe()`, applies the Session, then dispatches the buffered events. The Agent always publishes before it sends, so a buffered event never refers to a Session newer than the one just observed. A change in the observed session id is the activation boundary that the first unwrapped root snapshot provides today.
- Derived directly from the Session with no UI state: the mode line, transcript, tool progress, todos, the waiting prompts (`waiting_sessions` over the root and `live.children`), the Agents picker and viewport (from `live.children`), restorations (`pending_restorations` plus `Command::AcknowledgeRestoration`), and the error.
- A new session is detected by comparing `session.id()` with the last id the UI saw, as today (`apply_session_snapshot`).
- **Render cache.** A per-turn cache keyed by `Arc::ptr_eq` replaces the whole-session `render_cache` (`model.rs:496`). Finished turns are never re-projected; only the in-flight turn is. The thinking spinner stays on the 250ms tick, so a Running reasoning item does not force a re-projection every frame.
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
- **Removed.** `AgentEvent` (including `DecisionRejected` and `RememberRules`), `QuestionEvent`, `UiMsg::Agent`, `AgentEventSource` and `AgentEventReceiver`, `SessionEvent` wrapping, `DecisionRejection::SaveFailed`, and the child 250ms snapshot coalescing.
- **Kept in `protocol.rs`.** `Command` and the shared value types: `SubmissionId`, `AcceptedSubmission`, `QuestionId`, `Decision`, `DecisionRejection` (without `SaveFailed`), `ApprovalNote`, `AgentError`, `PreparationFailure`.
- **Remember rules.** A child's "always allow" stays one `Decision::Remember`. The child tells the root through an internal `ChildEvent` variant on the coordinator channel in `subagents.rs`, which the UI never sees.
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
    mode: Arc<str>,                                       // copy of the loop's ModeState.active_id, set on every publish
    tool_progress: imbl::HashMap<ItemId, Arc<ToolProgress>>, // pruned when the tool settles
    submission: Option<Arc<SubmissionOutcome>>,           // { id: SubmissionId, result: Result<AcceptedSubmission, AgentError> }
    error: Option<Arc<AgentError>>,                       // cleared on the next submit
    preparation_failures: imbl::Vector<PreparationFailure>, // goes with pending_restorations
    prompt_failures: imbl::HashMap<PromptKey, Arc<PromptFailure>>, // decision rejections and question failures
    children: imbl::Vector<(Uuid, Session)>,              // root only, appended in launch order (an OrdMap would sort by random uuid)
}
pub struct PromptKey { session_id: Uuid, tool_item_id: ItemId }
pub enum PromptFailure { Decision(DecisionRejection), Question(AgentError) }
```

- **Immutable replace.** `Option<Arc<..>>` fields are replaced whole, never edited in place.
- **Lifetime across `/clear`.** `mode` is the only field with no valid default. The loop's `ModeState` stays the authority, `live.mode` is copied from it on every publish, and `begin_new_session` keeps it. Every other field resets to empty on `begin_new_session`, on load and on recovery. A submission outcome is written after the switch, as the accepted-submission event is today.
- **Pruning.** `tool_progress` entries are removed when their tool settles, which matches today's `retain` in `apply_session_snapshot`. The UI then renders the final result from the `ToolItem`.
- **Prompt failures.** A rejected decision or failed question reply writes an entry under the item's `PromptKey`. The UI acts when an entry's `Arc` pointer changes (`PromptQueue::reject` or `fail_question`, plus the error message), and the Agent prunes the entry when the item stops waiting. A refusal the root builds for a child's approval is written under the child's session id.
- **Migration.** None. `imbl` serializes as a sequence and `Text` as one string, so `miso-session-v4` is byte-compatible. `live` is never written, and starts as `Default` on load and on recovery.
- **Equality.** `Session: PartialEq` now includes `live`. Tests that compare a loaded Session with a live one compare `durable_snapshot()` instead.
- **Slice access.** Accessors return iterators or `imbl` references, not `&[T]`. Roughly 400 call sites use slice APIs, mostly in tests. Most port directly (`imbl::Vector` supports indexing, `.last()`, `.len()` and reverse iteration). The range slice at `loop_task.rs:1390` and the slice patterns in tests (`types/tests.rs:906,1528`, `loop_task/tests.rs:1231`) are rewritten.

### Phasing (Approach A: vertical slices, green after every step)
0. **Baseline.** An ignored test records clone, append and write times on a 300-turn Session.
1. **Persistent Session.** `imbl`, `Text`, items, turns and the remaining fields become O(1) to clone.
2. **LiveSession publishes; the UI reads SessionView.** Rename `SessionRuntime`, publish inside the existing snapshot path, render the root Session from the view (events buffered, then observe, apply, dispatch), then add the per-turn render cache.
3. **Best-effort saving.** The saver, `durable_eq` and the simplified `SessionStore::write`; a `flush()` test barrier and the ported store-reading tests (about 120 assertions); every mutation through `update`; then delete the `persist_*` helpers, the Execution Gate's checkpoint wait and the tests pinned to the dropped guarantees (`loop_task/tests.rs:307,1067`, the persist-failure tests in `submission_tests.rs` and `materialization.rs`). Add the signal handlers. Saving comes before the event slices so that `loop_task.rs` is changed in a straight line, not by two phases at once.
4. **One slice per event variant**, root only, in order: Mode with Error and Restorations, ToolProgress, Submission, prompt failures (`DecisionRejected` and `QuestionEvent::Failed`). Approvals and questions need no slice, because the shared prompt work already made them Session state. `RememberRules` becomes an internal child-to-coordinator signal. Each slice adds its `LiveState` field, derives it in the UI, and stops the root from emitting the variant. The variants stay, because child loops still emit them.
5. **Children and cleanup.** Nest child Sessions in launch order, delete `SessionEvent` wrapping and the 250ms coalescing, then delete `AgentEvent` and the event channel and move tui-realm to `NoUserEvent`. Finally the glossary, ADR-0011 and `AGENTS.md`.

## Trade-offs
- **Alternatives considered:**
  - Keep `AgentEvent` and only make snapshots cheap (an `imbl`-backed snapshot plus a background saver). Rejected: it leaves two sources of truth and the edge-triggered logic in the UI.
  - A shared `RwLock<Session>`. Rejected: readers and writers block each other, and a panic mid-write leaves a half-changed Session visible to the UI and the saver.
  - `Vec<Arc<Turn>>` with `Arc::make_mut`. Rejected: still deep-copies inside each node; `imbl` shares structure at every level.
  - Durability checkpoints with a flush barrier. Rejected: they couple every state change to a disk write, and best-effort saving was chosen. Reconsidered after review with only the fsyncs removed: still rejected, because the exposure that remains is a few milliseconds.
  - A change-list `SessionView` (`Observation { changes }`). Rejected: it rebuilds `AgentEvent` by diffing frames.
  - A global panic hook for saving. Rejected: it can fire while a write is in progress, and it duplicates the per-loop save on Drop.
  - A debounce timer (250ms). Rejected: the number was arbitrary; the self-pacing loop paces itself by the cost of a save.
  - fsync and a lock file on each save. Rejected: fsync protects only against kernel crash and power loss, and a lock covers only the cross-process case, which is out of scope.
  - Plain `fs::write` without the temp file. Rejected: a crash mid-write truncates the record and the whole Session can no longer be resumed; the rename costs one line. A fixed `.tmp` name would let two writers tear each other, so the temp file is unique (`NamedTempFile`).
- **Why this approach wins:** one source of truth, a view that is a pure function of the Session, constant-cost publishing, and one deep module that owns publishing, saving and recovery.
- **Known limitations, accepted on purpose** (to be recorded in ADR-0011):
  1. Saving is best effort. A kill -9 or OOM kill loses at most the save in flight, and a tool may have run without its Running state on disk. After resume, recovery reports a tool as Interrupted only if its Running state was saved; otherwise it reports Cancelled, so the model may read "cancelled" for a command that ran. The window is a few milliseconds, because the saver writes as soon as the Running state is published, and a shell call that matches no Permission Rule needs approval again before it can repeat.
  2. "Accepted" no longer means "stored". A submission can be accepted and then lost by a hard crash.
  3. Power loss or a kernel crash may revert a Session to an older version, because there is no fsync.
  4. The UI sees only the latest value. Everything it acts on is keyed by id, so this is safe.
  5. The tests pinned to the dropped guarantees are deleted on purpose.
  6. Test churn: about 100 UI tests inject `AgentEvent`s (76 of them `SessionSnapshot`), a few dozen Agent tests match on events other than snapshots, and about 400 sites use slice access. The phasing spreads this over the slices.
  7. `imbl` costs a dependency, chunk memory overhead and some rewrites of range slices and slice patterns.
  8. The shared prompt work records "approval is persisted before execution" (ADR-0001) and "persist before release" (`src/agent/CONTEXT.md:213-214`). This design drops both: an approval is no longer durable before the call runs. After a crash, recovery never restores approval authority, so a call that was approved but not yet saved is asked again or cancelled. ADR-0001 and the CONTEXT.md rule are amended in the same change.

## Open Questions
- **Cross-process locking.** Two Miso processes that resume the same Session would overwrite each other's record. This was out of scope here; it needs its own decision (lock file, or refuse to open a Session another process holds).
- **Child questions.** `QuestionTool` is registered for every loop, but child loops accept only `ToolApproval` commands and the root answers only its own questions. This change preserves that behaviour; whether children should ask questions at all is a separate decision.
- **bd miso-7fo5.** This design supersedes the "UI reads Session state from a watch" part of that issue, and puts failures into the Session rather than behind a per-`Command` oneshot reply. Its oneshot-reply and root-ordered-prompts ideas are left to that issue, which is for the maintainer to narrow or close.
- **Is `Text` worth it?** The UI joins the chunks back into one string at render time, and the in-flight turn is re-rendered every frame. The baseline test decides: `Text` is kept only if its per-delta cost beats the `String` baseline; otherwise streamed text stays a `String` inside an `Arc`'d item, and the rest of the design is unchanged. If it is kept, callers (the UI's wrapping code takes `&str`) concatenate at render time, which is cheap with the per-turn cache.

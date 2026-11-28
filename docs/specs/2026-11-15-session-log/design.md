# Session Log

Spec 2 of 4 for [ADR-0015](../../adr/0015-agent-daemon-and-client-protocol.md) (epic miso-qk46; task miso-qk46.1). Spec 1 was [Per-Session Context](../2026-11-13-per-session-context/design.md).

This spec re-cuts the rest of the epic:

| Spec | Scope |
|---|---|
| 2 (this) | The Session becomes event-sourced and is saved as an append-only log; an attach API, tested in-process |
| 3 | Daemon process, socket and the TUI as a Client, syncing from the log |
| 4 | `miso acp` |
| separate, small | Prompt Timeout, and continuing a cut-off turn after a crash |

## Problem

- **Two copies of a Session have to stay in sync.** ADR-0015 moves the Session into a daemon, and every Client keeps its own copy. Today there is one copy, shared in memory, so nothing describes how a Session changes. The UI spots changes by comparing pointers on the shared object (ADR-0012), and one-off outcomes by `Arc::ptr_eq`, epochs and ids (`src/ui/realm/model.rs:1228-1365`). None of that survives a process boundary.
- **Saving rewrites the whole Session.** Every save serialises the full Session to a temp file and renames it (`src/session_store.rs:195-224`). The cost grows with the Session, and only a record's first write is fsynced.
- **Nothing stops two writers.** Two Miso processes that resume one Session overwrite each other's record. ADR-0011 records this gap (`docs/adr/0011-session-as-persistent-shared-state.md:39`).
- **Retries aren't safe.** A request carries no id that is kept with its effect. Only `SubmitComposer` has a `submission_id`, and its result lives in a live-only slot (`src/agent/types/live.rs:227-233`).
- **Who has the problem:** spec 3 (the daemon and its Clients) depends on this. Every user benefits from cheaper saves and from not being able to corrupt a Session from two terminals.

## Scope

**In scope**
- Every durable change to a Session is a `SessionEvent` applied by `Session::update`. Pure deciders replace the `&mut` mutators, and the Agent loop commits their events instead of mutating the Session.
- Each Session is saved as an append-only JSONL log of numbered events, one log per Session including children. This replaces the v5 whole-file record.
- Streaming text, reasoning and tool progress are `LiveDelta`s: applied in memory and published, never logged.
- Opening a v4 or v5 file imports it into a log.
- One writer per Session, enforced with an exclusive lock on the log.
- Session-changing requests carry a request id, kept with its effect, so a retry gets the original reply, even after a restart.
- An attach API (snapshot, or events since N, then numbered events and live deltas), behind the `daemon` feature and exercised only by tests.

**Out of scope**
- The daemon, the socket and the TUI as a Client (spec 3). The TUI keeps reading the published Session in-process.
- Typed replies replacing the UI's one-off outcome slots (`LiveState.submission`, `error`, `prompt_failures`, `preparation_epoch`). They stay until spec 3 moves the TUI.
- Stored snapshots, compaction and log rotation.
- The Prompt Timeout, and continuing a cut-off turn after a crash.
- `miso acp` (spec 4).

## User Stories

- **US-1 (must) A crash loses no settled change.**
  - Given a running Session, when the process is killed, then on the next open every appended event is replayed.
  - Unsettled streamed text is lost. Recovery's decisions (turn Interrupted, tools Cancelled or Interrupted) are appended as events.
- **US-2 (must) Saving costs one append per settled change.** Given a Session of any length, when a turn, item or setting settles, then its events are appended. Nothing is rewritten.
- **US-3 (must) Existing Sessions still open.**
  - Given a v4 or v5 file, when it is opened by resume, continue or recovery, then a `<id>.jsonl` starting with a `Created` event carrying the imported Session is written and the old file is removed.
  - `--continue` and `--resume` behave as before.
- **US-4 (must) One Miso per Session.**
  - Given a Session open in one Miso process, when another process resumes it, then the second fails with an error naming the Session id.
  - The lock is released when the first process exits or crashes.
- **US-5 (must) A client can attach and follow a Session** (tests only in this spec).
  - Attach returns the Session snapshot and its current sequence number; numbered events and live deltas follow.
  - Attaching with `since = N` returns the logged events after N.
  - A `since` beyond the current number gets a snapshot.
- **US-6 (must) Retries are safe.**
  - Given a Session-changing request with a request id, when it is retried, also after a restart, then the original reply is returned and nothing happens twice.
  - This holds for rejected requests too.
- **US-7 (must) Each subagent child has its own log.** The parent's log records the spawn call and the delegated result as ordinary upserts.
- **US-8 (must) Nothing else changes for the user.**
  - The TUI behaves as today apart from US-4.
  - The attach API is compiled only with the `daemon` feature. The log store is not feature-gated.

## Constraints

- **ADR-0003:** parse, don't validate. A log line is parsed into a `LogLine` at the edge, and `update` rejects an event that would break a Session invariant.
- **ADR-0008:** events, deciders and `update` live in `agent::types` (no IO), the log is an IO edge under `session_store`, and the UI is untouched.
- **ADR-0011** is amended:
  - Inside the Agent, a Session changes only by events.
  - The saver is replaced by an ordered log writer.
  - The published Session stays an immutable value.
- **ADR-0012:** `update` and `stream` copy on write, so `Same` and `ptr_eq` change detection still works and a no-op publishes nothing.
- **Per-Session Context (spec 1):** the log carries the Session Origin. One store root serves every Project. Paths and permissions are unchanged: 0700 directories, 0600 files, no symlinks.
- **Gates:** `make lint` and `make test` cover the default build and `--all-features`.

## Context

### How other agents do it

These are local checkouts in `~/code`.

| | Store | Live stream | Reattach | Crash | Retries |
|---|---|---|---|---|---|
| codex | append-only JSONL rollout; compaction appends a checkpoint; per-thread writer lock | deltas and begin events never logged | snapshot + subscribe in one step; no numbers on the stream | appends `TurnAborted`; daemon restart continues with "check state first" | preconditions (`expected_turn_id`) only |
| pi `durable` | append-only JSONL of numbered commits; torn tail repaired on open | numbered commit feed; streamed output deferred about 1 s | windowed snapshot, then changes | intent logged before a tool runs; only safe tools rerun | `requestId` stored in the same commit as its effect |
| opencode | SQLite, with an event log written in the same transaction as the state | deltas live-only; seq never sent | refetch (web) or silent loss (TUI) | tool parts left `running` | none |
| zerostack | one JSON file rewritten whole | none | none | none | none |

Lessons taken:
- Log settled changes only, and keep deltas live.
- Number every line and send the number.
- Repair a torn tail on open.
- Enforce one writer with a lock.
- Write crash decisions into the log.
- Store request ids with their effect.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Session mutation | 46 `&mut self` methods on `Session` (`src/agent/types.rs`) plus 15 on `LiveState` (`live.rs`), reached through `LiveSession::update` from about 90 call sites, mostly in `loop_task.rs` | delete the `&mut` mutators: side-effect-free deciders return `Vec<SessionEvent>` and `Session::update` folds them | Replay reproduces the live Session (US-1) |
| Ids and clocks inside transitions | `create_pending_user_turn`, `start_assistant_turn`, `append_response_text`, `append_provider_tool_call` and `import_child_result` mint Uuids; `complete_reasoning_item` reads `SystemTime::now()` and `settings.model` | modify: values are minted when the event is built and carried inside it | Deterministic replay (US-1) |
| Batched changes | Clone-then-swap sites: shell rules (`loop_task.rs:1758`), enqueue (`:1864`), decide (`:1398`), answer (`:1470`), todo settle (`scheduler_reducer.rs`) | modify: one request becomes one ordered batch, committed together | One request, one atomic effect (US-6) |
| Paths outside `update` | `publish` at loop start, `begin_new_session`, startup recovery (`recover_startup_session`, `recover_children_in`), `acknowledge_restorations` on a stored Session | modify: all go through `commit` | Crash decisions in the log (US-1) |
| Streaming | `append_response_text`, `append_reasoning_summary_delta`, `set_tool_progress`; Streaming turns are already trimmed from disk (`durable_snapshot`, `durable.rs:104`) | reuse the rule: deltas live-only, the settled item logged | US-2 |
| Live-only state | `LiveState`: submission, error, prompt failures, preparation epoch, tool progress, mode, config, children | reuse unchanged in this spec | US-8 |
| Change detection | `Same` / `ptr_eq` (`src/identity.rs`) | reuse: `update` keeps structural sharing | US-8 |
| Store write | `SessionStore::write`: whole-file temp + rename, fsync on first write | replace: append to `<id>.jsonl` | US-2 |
| Saver | `saver.rs` coalesces publishes, skips when `durable_eq` holds, stamps `created_at`/`updated_at`/`branch` | delete: the log writer appends every batch in order; metadata moves to the first line | US-2 |
| Finding Sessions | `latest()` parses every root file in full and picks max `updated_at`, filtered by Workspace Root | modify: scan each root log for its `Created` line, the latest `SessionSet(Origin)` and the last line's `at` | `--continue` (US-3) |
| Children | `<root>/children/<child>.json`, written by the child's own Live Session | modify: `<root>/children/<child>.jsonl` | US-7 |
| Invariants | `validate()` (`durable.rs:234-353`), `check_persistable`, todo bounds, shell-rule bound | reuse: `update` enforces them per event; replay validates once at the end | ADR-0003 |
| Old formats | `RawV4Record` / `RawV5Record`, `SessionFormat` | reuse as import-only parsers | US-3 |
| Concurrency | none across processes | new: exclusive `flock` on the log while a Live Session holds it | US-4 |
| Request ids | `SubmitComposer{submission_id}`, result in a live slot | new: a request id on every Session-changing request, kept on its events or in `Rejected`; index rebuilt on replay | US-6 |

### Gotchas

- `settings` (model, reasoning effort) and `accumulation` are not persisted today. Only `kind.Root.model` is (`record_settings_model`, `types.rs:565`). Events carry what replay needs, not the runtime settings.
- Mode and config (`ConfigState`, set by `/config` through `Command::SetSetting`) live only in `LiveState` and are not logged.
- Children run their own Live Session. The root holds copies of them only in `LiveState.children` (`put_child`), which stays live-only.
- `Session` is `Serialize` only. Reading goes through `RawSession` → `Session::try_from`. `ToolItem` skips `question` when serialised, and `ShellRules` drops bad rules leniently on read.

## Architecture

### Functional core: `src/agent/types/event.rs` (no IO)

A Session has exactly two kinds of side-effect-free function. Nothing changes a Session in place.

- **Deciders** replace today's 46 durable `&mut` mutators, which are deleted:
  - each is `fn x(&self, …) -> Result<(R, Vec<SessionEvent>), Rejection>` (or returns a `LiveDelta`);
  - it checks the same rules as the mutator it replaces, and mints ids, timestamps and the model;
  - it returns the events for the change plus any result the caller needs.

  Their ~470 test call sites move to decide-then-update.
- **`Session::update(&self, &SessionEvent) -> Result<Session, ApplyError>`** is a plain fold:
  - copy on write, so untouched turns and items keep their `Arc`s;
  - it replaces or inserts by id, never by position, so it works on a partial copy, which spec 3's Client window needs;
  - it rejects an event that names an unknown turn or item, or that would break an invariant, reusing the checks in `validate()`;
  - it holds no business logic and never mints or reads anything.
- **`Session::stream(&self, &LiveDelta) -> Result<Session, ApplyError>`** starts a Streaming assistant turn, appends text or reasoning, or sets tool progress.
- **`SessionDraft`** is a working copy for one request:
  - it holds the Session, the events applied so far in order, and in-memory-only changes (accumulation, settings, `LiveState`);
  - chained steps fold onto it one decider at a time, so a later step reads the earlier one's result;
  - `LiveState` mutators stay `&mut` methods on the draft.

### What gets logged: the log mirrors `logged_snapshot`

- **Streaming turns:** a Streaming assistant turn, with its text and reasoning, is live-only (`LiveDelta`s) until its first tool item. The decider for that first tool call emits `TurnUpserted` (the turn header), an `ItemUpserted` for every earlier item not yet logged, then the tool's `ItemUpserted`, so a crash keeps the text before the last tool call.
- **Late turn headers:** a new turn's `TurnUpserted` carries `after: Option<TurnId>`, its nearest logged predecessor, so an assistant header logged late replays before turns (such as Steering) logged while it streamed.
- **Reasoning after a tool call:** a reasoning change to an item already logged (because a tool call logged it) is logged as an `ItemUpserted`.
- **Leaving Streaming:** when a turn leaves Streaming (await tool response, finalize, interrupt, recovery), its decider emits `ItemUpserted` for each non-tool item not yet logged. Each carries `after: Option<ItemId>`, its predecessor in the turn, so replay keeps the order. A crash before then loses only text that is not on disk today either.
- **User turns:** a user turn is upserted without its snapshot tool items, which are upserted once each. Status changes then re-log only the small turn header.
- **Origin:** a Launch Directory replaced on resume is logged as `SessionSet(Origin)`; readers use the latest origin.
- **Removals and moves:** `TurnRemoved` removes any turn (a rejected pending user turn, a Materializing turn dropped by recovery). A move is a removal plus an upsert; `select_child_results` moves delegated-result turns to the end.

### Single writer: `LiveSession` (`src/agent/live_session.rs`)

- `update(closure)` and `publish` are replaced by:
  - `draft()`, which returns a `SessionDraft` of the current Session;
  - `commit(draft)`, which hands the draft's events to the log writer with the next sequence numbers, takes its in-memory changes, and publishes once;
  - `stream(delta)`, which applies and publishes; nothing is written.
- The loop starts from the real initial Session (the model is set before seq 1), so there is no separate startup publish.
- It keeps the request index, request id → `Reply`, built on open from the logged `request_id`s and `Rejected` events.
- Startup recovery, `/new`, child import and `acknowledge_restorations` are ordinary commits. Recovery appends each unsettled child's decision to that child's log first, then commits the root's recovery and imports as one batch.
- The published Session and `SessionView` are unchanged, so the UI is untouched.

### IO edge: `SessionLog` (`src/session_store/log.rs`; replaces record writing and the saver)

- **`open_writer`** (blocking; called before the loop starts, as today):
  1. Take an exclusive `flock` on `<id>.jsonl`; fail with `Locked` if any other open file holds it.
  2. Read lines. A torn last line, or an unfinished last commit (no line with `end: true`), is truncated and logged as a warning; any other bad line is `Corrupt`, as is a `Created` after line 1.
  3. Check the seqs run 1, 2, 3 … with no gap.
  4. Fold every line, then validate once.
  5. If no `.jsonl` exists but a v4/v5 `.json` does, parse it with the existing import parsers, write a new log whose first line is `Created` carrying that Session (its `at` is the record's `updated_at`), fsync it, then remove the `.json`.
- **`read_log`:** takes no lock and ignores an incomplete last line or unfinished last commit. It serves readers while a writer is live: listing, `children()`, tests, and the replay check.
- **Writer thread:** a dedicated OS thread rather than a tokio task, so it outlives runtime shutdown.
  - It receives committed batches in order, writes one line per event, and flushes.
  - It fsyncs, coalesced, when a batch carries a terminal turn status (Finalized, Interrupted) or a settled tool call.
  - A flush request returns an ack once everything before it is written and synced. `Drop` and child completion wait for that ack, so a child's outcome is on disk before the root imports it.
  - On a write error it truncates back to the last good offset and poisons the log, and later commits fail with `Poisoned`. It never writes past torn bytes. The Live Session publishes the failure once as an error and continues unsaved.
- **Creating and deleting a log:**
  - A log is created lazily, by its Session's first durable commit, with `Created` as seq 1 carrying the whole Session, so changes made before the first turn are kept.
  - When a commit leaves a root with no turns and no Pending Restorations, the log is deleted under its lock, as today's empty record is removed.
  - A commit made only of `Rejected` on a root with no log is indexed in memory but not written.
- **Finding Sessions:**
  - `latest()` and listing scan each root log through `read_log` for its `Created` line, the latest `SessionSet(Origin)` and the last line's `at`, skipping a log whose first line fails to parse; this is O(total log bytes), accepted because the origin may be on any line;
  - `children()` replays child logs fully, because the loop and recovery use whole child Sessions.
- **Restorations on an earlier Session:** `acknowledge_restorations` for a Session that is no longer live (after `/new`) is a one-shot `open_writer`, append and close. On `Locked`, the restoration stays queued for redelivery.

### Requests and attach

- **Requests:** a Session-changing request travels in an envelope, `Command::Request{request_id, reply, command}`, beside the existing `SessionCommand` wrapper. The UI's `Command` construction sites don't change.
  - Every commit the request makes is applied and published in memory at once, but held and written as one batch carrying the id at the end of the request, and the one reply is sent once the writer has acked a barrier queued behind the batch.
  - One reply per id: the barrier is queued when the request settles, so a later stop or discard cannot fail it, and each barrier is acked for what came before it only, so a later failing batch does not fail an earlier synced request. The index holds the id as pending until the ack; a retry in that window waits for the same final reply as the original, including `Failed`.
  - A failed append or log removal is final for that log: later commits fail `Poisoned`, and the user sees the one write-failure error (told again after `/new`). A new log refuses a file that already holds lines.
  - Held-commit window: a handler that awaits (Cancel draining the scheduler, `/clear` draining children, Shutdown, a model switch resolving a provider) holds every commit made meanwhile, settled tool results and child imports included. A crash in that window loses them, and recovery marks those tools Interrupted or Cancelled. This is the accepted price of one atomic effect per request.
  - A retry with a known id is answered from the index without touching the Session. The index is rebuilt from the log on open.
  - The reply to a request addressed to a child covers delivery to the child, not its effect (tracked for spec 3).
  - A request that is only `Rejected` on a root with no log is answered from memory only, so its retry after a restart is not guaranteed.
- **Attach (behind the `daemon` feature):** `LiveSession::attach(since)` subscribes to the broadcast first, then returns a starting point:
  - a snapshot (the in-memory Session and the last written seq), or the logged lines after `since`, read with `read_log`;
  - duplicate seqs from the overlap are dropped;
  - the receiver then carries committed lines and live deltas, each delta tagged with the last committed seq; a request's held commits are broadcast only once written, and its deltas go out at once, ahead of its lines;
  - deltas applied inside a draft are broadcast too;
  - a lagged receiver is a gap: the Client attaches again with `attach(None)` for a snapshot, because Events carry only logged lines and missed deltas cannot be replayed;
  - the broadcast closes on `/new` and when a turnless root's log is deleted; followers must attach again with `attach(None)`, never with their last seq, which may belong to another log. `Attachment.session_id` tells a client whether the Session changed.

### Test seams

- **Deciders and `update`:** pure unit tests (upsert, `after` ordering, removal and move, unknown id, invariant rejection, structural sharing kept, serde round trip). Round trips for a `[reasoning, response, tool, response, tool]` turn through await, resume and finalize, a crash in each status, and a child-result move.
- **`SessionLog` against a temp dir:**
  - torn tail;
  - corrupt middle line;
  - seq gap;
  - import from the v4 and v5 golden fixtures;
  - a lock held by a second `open_writer`;
  - `read_log` while a writer is live;
  - fsync points (a counting seam);
  - truncate and poison on a write error;
  - empty-root deletion.
- **`LiveSession`:** one publish per commit, the request index across reopen, and the attach paths (snapshot, since N, future N, lag).
- **Replay check:** in `LiveSession`'s `Drop` (debug builds, skipped while panicking), after the final flush, read the log with `read_log` and compare `serde_json::to_value(logged_snapshot())` of the replayed Session with the final published Session's. It compares by value, because a replayed Session shares no pointers. It runs under every `LoopHarness` test and the 125 integration tests, and is the safety net for the conversion.
- **Seeding:** a test-only `seed_log(store, &Session)` writes a log starting with `Created`. It replaces today's `store.write` seeds.

## API Design

### `SessionEvent` (serde, tagged by `type`)

| Event | Meaning |
|---|---|
| `Created{id, kind, origin, branch, created_at, session}` | Seq 1 of every log, and only seq 1: a new Session, a child's first write, a v4/v5 import or a test seed. Carries the whole Session. |
| `TurnUpserted{turn: TurnHeader, after}` | Inserts or replaces a turn by id. A `TurnHeader` is a user turn (id, status, timestamps, its user items, but not its snapshot tool items), an assistant turn (id, status, `started_at`) or a whole delegated-result or summary turn, so items reach a user or assistant turn only through `ItemUpserted`. Inserting from a header creates the turn with no items; replacing keeps the items it already holds. `after: Option<TurnId>` is used only for a new turn: it goes right after its nearest logged predecessor (first when `None`); a replaced turn stays where it is. |
| `ItemUpserted{turn_id, after, item}` | Inserts or replaces an item by id: an assistant item (response, reasoning, tool) or a user turn's snapshot tool item. A new item goes right after `after`, or first when `after` is `None`. |
| `TurnRemoved{turn_id}` | Removes a turn. A move is a removal followed by an upsert. |
| `SessionSet(SessionField)` | `Todos(..)`, `ShellRules(..)`, `Model(Option<ModelId>)`, `Restorations(..)`, `DelegationOutcome(..)` or `Origin(SessionOrigin)` (a replaced Launch Directory; changes nothing in memory, readers use the latest). |
| `Rejected{reason: Rejection}` | A request that changed nothing. `Rejection` covers today's `DecisionRejection` and `SubmissionError` cases. |

### `LiveDelta` (never logged)

- `AssistantTurnStarted{turn_id, started_at}`
- `TextChunk{item_id, text}`: creates the response item if it is new.
- `ReasoningChunk{item_id, provider_id, text, started_at}`
- `ReasoningCompleted{item_id, provider_id, summaries, content, encrypted_content, provider, started_at, ended_at}`: completes the reasoning item, creating it if new.
- `ToolProgress{item_id, progress}`

### `LiveSession`

- `draft() -> SessionDraft`
- `commit(draft: SessionDraft) -> Result<SeqRange, LogError>`: takes no request id; inside a request it joins the open request's scope.
- Request scope:
  - `begin_request(request_id, reply) -> bool` answers a known id (`knows_request`, from the index; a retry during a pending delivery joins it) and returns `false` (leave the Session alone), else opens the scope; opening one finishes the one before;
  - `record_rejection(reason)` makes the open request's reply `Rejected`;
  - `suspend_request() -> SuspendedRequest` puts the open request aside while another command is handled, and `resume_request(SuspendedRequest)` reopens it (a suspended request must hold no events yet);
  - `finish_request()` writes the held events as one batch with the id, queues the batch and its barrier, and sends the reply after the writer acks.
- `stream(delta: LiveDelta) -> Result<(), ApplyError>`
- `reply_for(request_id) -> Option<Reply>` (test-only; retries are answered through `knows_request` and the index with its pending deliveries) reads the index, where `Reply` is `Accepted{seqs: SeqRange}` (the request's own lines; the seqs exclude a `Created` line), `Rejected{reason: Rejection}` or `Failed{message}` (the log write failed; the change stays in memory).
  - A cancelled or failed model switch is `Rejected{SwitchCancelled}` or `Rejected{SwitchFailed{message}}`.
  - Known limitation (for spec 3, tracked in miso-qk46.39): a refusal reported only through live state (an error) comes back as `Accepted` with an empty range. A request addressed to a child is answered `Accepted` once it is delivered to the child, not once it took effect there.
- `async fn flush(&self)`: waits for the writer's ack; it returns nothing.
- `async fn attach(&mut self, since: Option<Seq>) -> Result<Attachment, LogError>` (`daemon` feature):
  - `Attachment{session_id, start, ..}`, read with `Attachment::recv()`, which drops overlap lines and returns `None` when the log closes;
  - `start` is `Snapshot{seq, session}` or `Events(Vec<LogLine>)`;
  - `SessionUpdate` is `Committed{..}` or `Delta{after_seq, delta}`; a `Committed` may be part of one commit, split around draft deltas at decider boundaries, and only the last chunk carries `end`.
- `RequestId` is a Client-generated Uuid, the index lives as long as the Live Session (across `/new`) in this process; after a restart only the reopened Session's ids are loaded, and an older id's `Accepted{seqs}` points into the previous Session's log. Requests that change nothing, such as opening a picker, carry none.

### Errors

- `ApplyError`: unknown turn or item, or an invariant broken, with the rule's message.
- `LogError`:
  - `Io`;
  - `Locked{session_id}`;
  - `Corrupt{line, reason}` (a bad line before the last);
  - `Gap{expected, found}`;
  - `Apply(ApplyError)` (replay failed);
  - `Import(SessionStoreError)` (a v4/v5 file failed to parse);
  - `Poisoned` (an earlier write failed).
- Startup maps `Locked` to an error naming the Session id ("Session <id> is open in another Miso process"). The other `LogError` variants surface as today's parse and validation errors.

## Data Model

- **`TurnHeader`:** `User{id, started_at, ended_at, items, status}`, `Assistant{id, started_at, status}`, `DelegatedResult(DelegatedResultTurn)` or `Summary(SummaryTurn)`, externally tagged like `Turn`. It has no item fields, so a header cannot carry items. The `Created` event keeps `id` and `kind` beside its Session so listing reads them without parsing it.
- **Log line:** `{"seq": 1, "at": "<RFC 3339>", "request_id": "<uuid>", "event": {"type": "...", ...}, "end": true}`, one JSON object per line.
  - `request_id` is omitted when there is none.
  - `end: true` marks the last line of each commit and is omitted otherwise. Open and `read_log` drop an unfinished trailing commit like a torn line, so a request is never half-replayed (US-6).
  - seq starts at 1 and increases by one; lines from one `commit` are written together and share its `request_id`.
- **Paths:** `sessions/<project-key>/<id>.jsonl` and `sessions/<project-key>/<root-id>/children/<child-id>.jsonl`. Permissions are 0700/0600, and symlinks are refused.
- **Lock:** an advisory exclusive `flock` on the log file through `libc` (already a dependency), held by `open_writer` for the Live Session's life and released by the OS on exit or crash. Readers use `read_log` and take no lock.
- **Migration:** a v4/v5 `<id>.json` is imported on first open into `<id>.jsonl` (`Created` at seq 1 with `at` set to the record's `updated_at`, fsynced), then removed. Older Miso builds cannot open an imported Session.
- **Creation:**
  - A Session's log is created lazily, by its first durable commit.
  - A root with no turns and no Pending Restorations has no log, as today.
  - `/new` fsyncs and releases the old log, and the new Session starts its own.
  - A child's log is written before the parent gets its receipt, as today.
- **Listing:** the first line gives the id, kind and origin, a later `SessionSet(Origin)` replaces the origin; the last line's `at` is the updated time.
- **Validation:** replay folds every event and validates once at the end; a live draft validates once per decider result.
- **No compaction or stored snapshots.** Open replays the whole log. The log holds about what a v5 file holds today, plus superseded values a v5 rewrite dropped (withdrawn input, acknowledged restorations, earlier item states): deltas are not logged, text is logged once when its turn leaves Streaming, and a status change re-logs only a small turn header or the one item that changed.

## Terminology

These are new terms. `CONTEXT.md` is updated when the code lands, not by this spec.
- **Session Event:** a durable change to a Session, an upsert keyed by id; the only way a Session changes inside the Agent.
- **Live Delta:** a streaming change applied and published but never logged.
- **Session Log:** the append-only, numbered sequence of Session Events that is a Session's stored form.
- **Request Id:** a Client-generated id on a Session-changing request, kept with its effect.
- **Decider:** a side-effect-free function (it may mint ids and timestamps) that checks a change against the Session's rules and returns the Session Events for it.

These replace **Session Record**, which is retired in the glossary, and the **saver**.

## Trade-offs

- **Upserts over domain events** (approach B, chosen over one event per mutator and over hand-designed domain events):
  - The log records state, not intent, and a tool item appears about four times (requested, approved, running, settled).
  - In return, replay is plain replacement with no business logic, it can't drift from the live Session, it works on spec 3's partial window, and the events are the wire format.
- **No stored snapshots or compaction:** open replays the whole log and the log only grows. A stored snapshot plus segment rotation can be added when open time or size calls for it.
- **fsync at turn boundaries:** a process crash loses nothing. A power loss can drop the tail of a running turn, which recovery marks Interrupted.
- **`flock`:** it is advisory, guards only against other Miso processes, and is unreliable on network filesystems.
- **Import removes the v4/v5 file:** this is the same downgrade rule as v5.
- **`LiveState` stays in this spec:** the UI's one-off outcome slots and pointer tricks remain until spec 3 moves the TUI onto replies.
- **Request ids never expire:** one index entry per request for the Session's life.
- **`Rejected` lines:** they cost a line for a request that changed nothing, so a retry gets the same answer.
- **Pure deciders with no `&mut` wrappers:** about 470 test call sites move to decide-then-update. That is more churn than keeping wrappers or deriving events by diffing the Session, but it leaves exactly one way to change a Session. The conversion runs in parallel, one mutator group per worktree.
- **The log mirrors `logged_snapshot`:** a Streaming turn's text reaches the log only when the turn leaves Streaming or gains a tool call. Items carry `after` so replay keeps their order without logging whole turns.
- **Writer thread, not a synchronous append:** commits publish before the line is written, so a SIGKILL can lose a published but unwritten tail, which recovery handles like a crash today. `Drop` and child completion wait for the writer's flush ack.
- **ADR-0011 is amended:** events return as the only way a Session changes inside the Agent, and as its stored form. The immutable published Session and ADR-0012 change detection stay.

## Open Questions

None blocking. Carried to spec 3:
- **What a Client holds:** a read-only window of each Session (turns not yet in terminal scrollback, open prompts, footer state), changed only by applying events. User actions are requests.
- **Where the Session model lives:** the Client reuses `Session` and `update`, so the Session model moves to a module both sides import. This amends ADR-0015's consequence that the UI stops importing Agent types.

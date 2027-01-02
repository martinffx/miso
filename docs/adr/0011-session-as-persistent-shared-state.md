# ADR-0011: Session as Persistent Shared State

## Status

Accepted. Supersedes the `AgentEvent` contract of [ADR-0008](0008-event-driven-layered-architecture.md) and amends the approval-durability sentence of [ADR-0001](0001-approved-unsandboxed-shell-execution.md). Amended by [ADR-0012](0012-change-detection-by-structural-sharing.md): the Session publishes only when it changed, and a turnless root's existing record may hold Pending Restorations. The UI reading the published Session is superseded by [ADR-0015](0015-agent-daemon-and-client-protocol.md) (2026-12-11): the `watch` is gone, and Clients follow the Session's Feed into a Replica. The Live Session stands. Amended on 2026-11-16 by the Session Log (see Amendment below): a Session changes only by Session Events, and an append-only Session Log replaces the whole-file record and the saver. Amended by [ADR-0028](0028-clients-hold-a-window.md): the UI holds a Window of a Session, not the whole of it. Amended by [ADR-0029](0029-loops-drop-idle-history.md): an idle loop drops its Session's history and reads it back from the Session Log.

## Context

The Agent showed the UI its work through two routes: a full `Session` clone sent as a snapshot on every streamed token, and about ten one-shot `AgentEvent` variants. The UI had two sources of truth and rebuilt edge-triggered state from events. The Agent also saved the Session inline at about 30 call sites, each a synchronous write with fsyncs on the async task, and durability checkpoints (the Execution Gate's Running checkpoint, "accepted means stored", persist before release) tied every state change to a disk write.

## Decision

The Session is persistent immutable data, cheap to clone at every level. The Agent owns it through a Live Session and publishes it on a `watch` channel after every change. The UI reads it through a Session View, and everything it shows comes from that value. (Amended 2026-12-11: SessionView and the published watch were removed; Clients and tests read the Session through the Feed (a Replica) — see `docs/specs/2026-12-10-session-view-removal/`.) `AgentEvent` is deleted; `Command` is unchanged. Live-only state (mode, tool progress, submission outcome, error, prompt failures, Subagent Run Sessions) sits in one skipped field and never reaches a Session Record, so the record format is unchanged by it. `miso-session-v5` adds the Session Origin; v4 records are read and rewritten as v5 on their next save, and other unknown formats are still not migrated.

Saving is best effort. A background loop writes the latest durable state when it changes, one write at a time, coalescing what was published meanwhile. A failed save is logged and retried on the next change. The Live Session also saves on drop, which covers `/exit`, SIGTERM, SIGHUP (mapped to `Command::Shutdown`) and a panic in an Agent loop. `SessionStore::write` is a temp file and rename with no lock, so a process crash never leaves a torn record. A record's first write also fsyncs the file and its directory; rewrites do not. A child's first record is still written, and awaited, before the root receives its receipt.

## Considered Options

- Keep `AgentEvent` and only make snapshots cheap: rejected, it keeps two sources of truth.
- A shared `RwLock<Session>`: rejected, readers and writers block each other and a panic mid-write exposes a half-changed Session.
- Durability checkpoints with a flush barrier, or an fsync on every rewrite: rejected, they couple every change to a disk write for a window of a few milliseconds. Only a record's first write is synced.
- A debounce timer, a global panic hook, fsync plus a lock file: rejected as arbitrary, racy, or protecting only a case that is out of scope.

## Consequences

Accepted limitations:

- Saving is best effort. A kill -9 or OOM kill loses the unsaved tail, at most the save in flight.
- There is no Running checkpoint. A tool may run before its Running state is on disk. Recovery reports a tool as Interrupted only if its Running state was saved, and as Cancelled otherwise, so the model may read "cancelled" for a command that ran. The window is a few milliseconds, and a shell call that matches no Permission Rule needs approval again before it can repeat. (Amended 2026-12-31: see the amendment on cut-off work below.)
- Accepted no longer means stored. A submission can be accepted and then lost by a hard crash.
- An approval is no longer durable before the call runs. After a crash, recovery never restores approval authority, so a call approved but not yet saved is asked again or cancelled. (Amended 2026-12-31: see the amendment on cut-off work below.)
- Power loss or a kernel crash may lose the latest edits of a Session, because rewrites are not fsynced; the older version usually survives. A new Session's first record is synced, so it is never left empty or torn.
- A root Session with no turns is never written as a new record. An existing record may be overwritten to hold Pending Restorations until the UI acknowledges them, then it is removed, and a recovery checkpoint can leave such a record on disk. Text a submission rejected on a Session with no turns is therefore not durable, and a rejected first submission deletes the stored record once the UI acknowledges its restoration, not before.
- The UI sees only the latest value. Each outcome is acted on once, by id (submission), by `Arc` pointer (prompt failures) or by batch epoch (preparation failures), so skipped versions lose nothing. (Amended 2026-12: these cursors are deleted. The submission outcome, restorations and prompt failures are replies to the request that caused them, and mode, config, error and preparation failures are live changes the Agent emits. Live state no longer holds the submission, prompt failures or preparation epoch. See [ADR-0015](0015-agent-daemon-and-client-protocol.md) and `docs/specs/2026-12-01-agent-daemon`.)
- Tests pinned to the dropped guarantees were deleted on purpose.
- Test churn: tests that injected or matched `AgentEvent`s were rewritten to assert on the published Session. It exposes only the latest version, so an assertion on a transient intermediate state needs a stable end state or a gate that holds the state.
- The `imbl` dependency adds chunk memory overhead and required rewriting range slices and slice patterns.

Two Miso processes resuming the same Session still overwrite each other; cross-process locking needs its own decision. (Resolved by the amendment below.)

bd issue miso-7fo5 is partly superseded: the Session now carries the UI's state and failures are recorded in it, instead of behind a per-`Command` reply. Its reply and ordered-prompts ideas remain open for the maintainer to narrow or close.

## Amendment (2026-11-16): Session Events and the Session Log

Design: [Session Log](../specs/2026-11-15-session-log/design.md).

The Decision's saving paragraph and the record format are replaced:

- Inside the Agent a Session changes only by Session Events. Side-effect-free Deciders (they may mint ids and timestamps) check a change and return its events; the Session folds them copy-on-write by id, with no business logic. Streaming text, reasoning and tool progress are Live Deltas: applied and published, never logged.
- Each Session, child included, is stored as an append-only Session Log of numbered JSON lines (`<id>.jsonl`). It replaces the whole-file `miso-session-v5` record and the background saver. A writer thread appends each commit in order and fsyncs at turn and tool settle points; shutdown and a child's completion wait for it. A failed write is reported once and the Session continues in memory, unsaved.
- A v4 or v5 file is imported into a log on first open and removed, so older builds cannot open it.
- An exclusive lock on the log allows one Miso process per Session. This closes the overwrite gap noted above.
- A Session-changing request carries a Request Id, logged with its effect, so a retry gets the original reply, also after a restart when the request's effect reached the Session Log. A request that wrote no line, or ended Failed, is answered only by the live process.

What stands: the Session is persistent immutable data, the Live Session is its single writer, the UI reads the published Session through a Session View, and ADR-0012's change detection by pointer is unchanged. (Amended 2026-12-11: SessionView and the published watch were removed; Clients and tests read the Session through the Feed (a Replica) — see `docs/specs/2026-12-10-session-view-removal/`.)

Consequences that change:

- A process crash loses only what was committed but not yet written, and streamed text not yet settled.
- A request's commits are applied and published at once but written as one batch when the request ends. A handler that awaits (Cancel draining the scheduler, Shutdown, a model switch resolving a provider) holds every commit made meanwhile, settled tool results and child imports included; a crash in that window loses them, and recovery marks those tools Interrupted or Cancelled. This is accepted so each request has one atomic effect. (Amended 2026-12-31: the user's stop is the exception, see below.) Recovery's decisions (Interrupted turn, Cancelled or Interrupted tools) are logged as events.
- Saving costs one append per settled change rather than a rewrite of the whole Session.
- The log only grows; there are no stored snapshots or compaction, and open replays the whole log.
- Text of a withdrawn (rejected) User Turn and acknowledged Pending Restorations stay in the Session Log for the Session's life; the old record rewrite dropped them. Only a root left with no turns and no restorations deletes its log.
- The lock is advisory and unreliable on network filesystems.

## Amendment (2026-12-31): cut-off work continues

Design: [Restart Continuation](../specs/2026-12-30-restart-continuation/design.md). How a cut-off turn recovers is in [ADR-0015](0015-agent-daemon-and-client-protocol.md).

- A call that recovery would not rerun now waits until its start is saved, and does not run if that cannot be written. `read` and `skill` do not wait, because they are run again. A `!` command does not wait either: it is logged as Running when typed and is never run again.
- A stop of the Daemon first closes every Session Log. Commits already handed to a log's writer are written, if that takes no more than a second; a request's held commits are lost, as in a crash, and a later commit never returns. So nothing the stop itself ends is recorded. A `miso -p` run does the same only when its ordered stop runs out of time. The last writes are not waited for to reach the disk.
- The user's stop (a Cancel, or `/clear` on a root no other Client holds) is written at once, ahead of the request's batch, and before any tool is ended. A crash while a Cancel drains therefore does not continue the work.
- Loading a Session still runs nothing. It logs what it decided, and a loop then sends the reopened calls through the Execution Gate.
- The Session Log gains the `Continuation` and `Mode` fields and the `interrupted_by_restart` tool result. A build that predates them cannot open a log that holds one. Logs without them load unchanged and no format bump is made. Work cut off in a log with no `Mode` is ended when the Session is opened, because the Saved Default may offer tools its Mode did not.

# ADR-0011: Session as Persistent Shared State

## Status

Accepted. Supersedes the `AgentEvent` contract of [ADR-0008](0008-event-driven-layered-architecture.md) and amends the approval-durability sentence of [ADR-0001](0001-approved-unsandboxed-shell-execution.md). Amended by [ADR-0012](0012-change-detection-by-structural-sharing.md): the Session publishes only when it changed, and a turnless root's existing record may hold Pending Restorations. [ADR-0015](0015-agent-daemon-and-client-protocol.md) will supersede the UI reading the published Session once implemented. The Live Session and background saving stand.

## Context

The Agent showed the UI its work through two routes: a full `Session` clone sent as a snapshot on every streamed token, and about ten one-shot `AgentEvent` variants. The UI had two sources of truth and rebuilt edge-triggered state from events. The Agent also saved the Session inline at about 30 call sites, each a synchronous write with fsyncs on the async task, and durability checkpoints (the Execution Gate's Running checkpoint, "accepted means stored", persist before release) tied every state change to a disk write.

## Decision

The Session is persistent immutable data, cheap to clone at every level. The Agent owns it through a Live Session and publishes it on a `watch` channel after every change. The UI reads it through a Session View, and everything it shows comes from that value. `AgentEvent` is deleted; `Command` is unchanged. Live-only state (mode, tool progress, submission outcome, error, prompt failures, Subagent Run Sessions) sits in one skipped field and never reaches a Session Record, so the record format is unchanged by it. `miso-session-v5` adds the Session Origin; v4 records are read and rewritten as v5 on their next save, and other unknown formats are still not migrated.

Saving is best effort. A background loop writes the latest durable state when it changes, one write at a time, coalescing what was published meanwhile. A failed save is logged and retried on the next change. The Live Session also saves on drop, which covers `/exit`, SIGTERM, SIGHUP (mapped to `Command::Shutdown`) and a panic in an Agent loop. `SessionStore::write` is a temp file and rename with no lock, so a process crash never leaves a torn record. A record's first write also fsyncs the file and its directory; rewrites do not. A child's first record is still written, and awaited, before the root receives its receipt.

## Considered Options

- Keep `AgentEvent` and only make snapshots cheap: rejected, it keeps two sources of truth.
- A shared `RwLock<Session>`: rejected, readers and writers block each other and a panic mid-write exposes a half-changed Session.
- Durability checkpoints with a flush barrier, or an fsync on every rewrite: rejected, they couple every change to a disk write for a window of a few milliseconds. Only a record's first write is synced.
- A debounce timer, a global panic hook, fsync plus a lock file: rejected as arbitrary, racy, or protecting only a case that is out of scope.

## Consequences

Accepted limitations:

- Saving is best effort. A kill -9 or OOM kill loses the unsaved tail, at most the save in flight.
- There is no Running checkpoint. A tool may run before its Running state is on disk. Recovery reports a tool as Interrupted only if its Running state was saved, and as Cancelled otherwise, so the model may read "cancelled" for a command that ran. The window is a few milliseconds, and a shell call that matches no Permission Rule needs approval again before it can repeat.
- Accepted no longer means stored. A submission can be accepted and then lost by a hard crash.
- An approval is no longer durable before the call runs. After a crash, recovery never restores approval authority, so a call approved but not yet saved is asked again or cancelled.
- Power loss or a kernel crash may lose the latest edits of a Session, because rewrites are not fsynced; the older version usually survives. A new Session's first record is synced, so it is never left empty or torn.
- A root Session with no turns is never written as a new record. An existing record may be overwritten to hold Pending Restorations until the UI acknowledges them, then it is removed, and a recovery checkpoint can leave such a record on disk. Text a submission rejected on a Session with no turns is therefore not durable, and a rejected first submission deletes the stored record once the UI acknowledges its restoration, not before.
- The UI sees only the latest value. Each outcome is acted on once, by id (submission), by `Arc` pointer (prompt failures) or by batch epoch (preparation failures), so skipped versions lose nothing.
- Tests pinned to the dropped guarantees were deleted on purpose.
- Test churn: tests that injected or matched `AgentEvent`s were rewritten to assert on the published Session. It exposes only the latest version, so an assertion on a transient intermediate state needs a stable end state or a gate that holds the state.
- The `imbl` dependency adds chunk memory overhead and required rewriting range slices and slice patterns.

Two Miso processes resuming the same Session still overwrite each other; cross-process locking needs its own decision.

bd issue miso-7fo5 is partly superseded: the Session now carries the UI's state and failures are recorded in it, instead of behind a per-`Command` reply. Its reply and ordered-prompts ideas remain open for the maintainer to narrow or close.

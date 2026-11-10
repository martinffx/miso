# ADR-0012: Change Detection by Structural Sharing

## Status

Accepted. Amends [ADR-0011](0011-session-as-persistent-shared-state.md). Under [ADR-0015](0015-agent-daemon-and-client-protocol.md), once implemented, structural sharing drives the daemon's diff of the Session into protocol upserts, not the UI's reads.

## Context

ADR-0011 publishes the Session on a `watch` channel after every change. Change detection used a counter, `LiveState.revision`, bumped by every `LiveSession::update` whether or not anything changed. A no-op update woke the UI and the saver, the UI re-ran its whole sync pipeline, and the saver's stale-write guard compared revisions that could rewind or collide for child copies.

## Decision

A Session changes only by copy-on-write, so an unchanged Session shares every allocation with its predecessor. A mutator that has nothing to change returns before it calls `make_mut`. `LiveSession::update` clones the Session, runs the closure, and publishes and wakes the saver only when `!before.same(&after)`.

`Same::same` compares shared allocations by pointer and small values by `==`. It may say "changed" for values that are equal, never "same" for values that differ. An `imbl` vector small enough to be stored inline has no pointer identity, so it falls back to length and element-wise equality. The `Same` trait lives in `src/identity.rs` at the crate root, so the Agent and the UI both use it and the Agent never imports the UI. The UI skips its sync step when the observed Session is the same as the last one applied.

## Considered Options

- **A revision counter.** Rejected: it bumps on no-ops unless every caller reports honestly, and copies of a child inside the root's Session carry revisions that rewind or collide.
- **A `Changed` flag returned by mutators.** Rejected: every mutator and caller must thread and combine it, and a mutator that forgets to report silently loses an update.
- **A dirty counter that bumps only on change.** Rejected: it reintroduces the revision and still depends on mutators reporting honestly.
- **Deep `==` on every update.** Rejected: it walks the whole transcript on every streamed token.

## Consequences

- Every new mutator checks before it writes. A missed check costs one extra publish and one extra UI sync, not a wrong result. A debug assertion checks that two Sessions judged the same are equal.
- `same` destructures each struct exhaustively, so a new field fails to compile until it is compared.
- The saver reads only the latest published Session under its lock. It can skip intermediate states such as Materializing, so a rejected first submission may never be seen in a turnless form. That is why a turnless root's existing record may be overwritten to hold Pending Restorations until the UI acknowledges them, and then removed. It is still never written as a new record.
- A closure that returns an error after a real partial change still publishes.

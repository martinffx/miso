# ADR-0029: Loops drop idle history

## Status

Accepted. Amends [ADR-0011](0011-session-as-persistent-shared-state.md). See the
[design](../specs/2027-01-01-session-cache/design.md).

## Decision

A Daemon's memory must not grow with every Session left open, so a loop with no
work and no access for 60 seconds drops its Session's history and keeps the
Session's state. The next access replays the Session Log, which is now the only
copy of the history meanwhile. A loop waiting only on the user drops it too. An
attached Client, a config save and an MCP update are not access.

## Consequences

- What needs the turns waits for the load, and is served in order. A failed load
  refuses it and is tried again on the next access.
- A log that does not have every change keeps the history in memory.
- A load refuses a log that no longer ends at the line it ended at, or replays to
  other turn IDs or logged state.
- Only the loaded state gives a whole Session.
- The Claude Process ([ADR-0019](0019-claude-process-as-a-cache.md)) keeps its
  own text copy of the history until it closes, after 5 idle minutes.
- Freed memory may stay with the allocator, so resident memory need not fall.

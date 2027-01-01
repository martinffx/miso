# ADR-0028: Clients hold a Window of a Session

## Status

Accepted. Amends [ADR-0011](0011-session-as-persistent-shared-state.md),
[ADR-0013](0013-lazy-typed-views-over-the-published-session.md) and
[ADR-0015](0015-agent-daemon-and-client-protocol.md). See the
[design](../specs/2027-01-01-session-cache/design.md).

## Decision

A long Session must open and run in bounded memory, so the UI holds a Window:
the Session's state, the live end and the turns near what is read. It is not a
Session, so what needs all the history does not compile against one. The Daemon
answers for the rest: turns by `turns` requests, search by `find`.

## Consequences

- The UI reads an Excerpt, which says where turns are missing.
- Turns not used for a while are dropped and asked for again.
- A selection, a Find jump and exit printing load what they lack. Each can fail,
  and says so.
- With no Daemon, exit printing gives only what is held.
- `miso -p` and `miso acp` keep whole Sessions.

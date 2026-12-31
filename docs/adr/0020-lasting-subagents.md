# ADR-0020: Lasting Subagents, One Loop per Assignment

## Status

Accepted. Builds on [ADR-0008](0008-event-driven-layered-architecture.md) (the Agent owns every Session), [ADR-0010](0010-stateless-provider-calls.md) (provider calls are rebuilt from the Session) and [ADR-0011](0011-session-as-persistent-shared-state.md) (a Session changes only by Session Events). Design: `docs/specs/2026-12-15-lasting-subagents/design.md`.

## Context

A Subagent did one assignment, returned one result and was over. Neither main nor the user could redirect it while it worked, or follow up once it had finished. Its Session held one permanent outcome, and the Delegating Session accepted one result per child and absorbed the child's whole usage with it.

## Decision

A Subagent is a lasting Session: its saved Session Log is the Subagent, and running means an Agent loop is working on it. Its work is split into numbered Assignments, from 0. Each Assignment ends in one outcome and one Delegated Result, and a Subagent can return many.

**One loop per Assignment.** A loop still exits when its Assignment is done. A message to an idle Subagent starts a new loop from the saved Session, which opens the next Assignment. Opening a root also starts a loop for each Subagent whose Assignment a stop of Miso left open. Messaging is the same before and after a restart of Miso, and an idle Subagent holds no loop. (Amended 2026-12-31: the coordinator tells a loop whether it is stopped or closed. A stopped one saves the stop and settles. A closed one, whose root is ending, logs no stop, and leaves a turn waiting for the user, with its Assignment, open. A loop whose coordinator is gone settles nothing.)

**The Assignment is a type.** A delegation holds its start (the number, and the Session's usage and count of Assistant Turns when it began) and an optional outcome, and is open while the outcome is absent. Only settling sets the outcome, and only opening the next Assignment clears it. The stored shape holds the same fields: a log saved before this change has no number, no starting usage and no count of the Assistant Turns before it, and reads as Assignment 0 from zero usage and turn 0. Each is written only when it differs from that default, so such a log reads and writes unchanged and needs no migration. A new Session Event opens the next Assignment and is refused while one is open.

**Delegated Results count once.** A result carries its Assignment number. The Delegating Session imports at most one result per Subagent and number, and absorbs only the usage the Subagent gained since that Assignment began, so usage is counted once over any number of Assignments. A Subagent never starts an Assignment before its previous result is in the Delegating Session's log. The exception is a result main cannot record, because main's log cannot be written or the Subagent's loop could not save its outcome. Messages held for the Subagent are then refused, and it becomes idle. After a failed write of main's log, a later message can open its next Assignment, and main's log may never hold that result or its usage. After an unsaved outcome, the Subagent's own log can still hold the old Assignment open; messages are then refused until main's Session is resumed, which continues or settles it.

## Considered Options

- **Keep the loop alive between messages.** Rejected. It avoids the handover as a loop ends, but messaging after a restart would still need the reload path, so there would be two ways to wake a Subagent.
- **Separate guide and resume tools.** Rejected. A Subagent can finish just before a guide call arrives, which would then fail.

## Consequences

- An older Miso cannot open a Session Log that holds the new event, as with ADR-0017's `Yolo` field. Logs without it load unchanged and no format bump is made.
- Every result but a cancelled one that finds main idle and not held costs a main model call, even in a long exchange between the user and a Subagent; one that finds main working goes with its next call. This is accepted so that main always reacts.
- Starting a loop per Assignment re-sends the Subagent's whole history (ADR-0010) and loses the Provider's prompt cache for an idle Subagent.

Accepted and implemented: the Assignment state, the event that opens the next Assignment, the per-Assignment import and the restart of a stored Subagent are in place. A Subagent's log saves its model and reasoning effort (absent in an older log, which means the Delegating Session's current ones). The coordinator delivers a message to a Subagent: it steers a running one, holds the message while the Subagent ends, or restarts an idle one on its next Assignment, and main confirms each finished result only after it has imported it and flushed its own log. The default limit is 128. The root's `subagent` tool (actions `start`, `message` and `stop`) delivers messages, so a Subagent can now run more than one Assignment. The user's text to a Subagent is recorded in main's transcript as a Delegated Message, delivered and settled before the Client is answered, and a stop to a running Subagent is recorded once; the user's `!cmd` is delivered the same way, runs in the Subagent in any Mode (a Subagent's registry keeps the Delegating Session's tools for every Session, none root-only, for what the user types, never for the model), and is recorded as its command alone; the UI changes in the design are in place. ADR-0016's note on what a review of a Subagent's call sees is amended.

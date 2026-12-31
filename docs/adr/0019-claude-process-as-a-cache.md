# ADR-0019: The Claude Process Is a Cache

## Status

Accepted. Amends [ADR-0010](0010-stateless-provider-calls.md): one provider keeps a process between calls, and only as a cache. Builds on [ADR-0003](0003-type-driven-simplification-and-file-size.md), [ADR-0008](0008-event-driven-layered-architecture.md) and [ADR-0018](0018-os-native-shell-sandbox.md).

## Context

A Claude plan is usable only through the user's own Claude Code. `claude` is not a stateless API: it takes user text and tool results, keeps the conversation itself, and cannot be given earlier assistant or tool messages. It runs its own loop, so a tool call it makes waits inside the process until it gets a result. ADR-0010 requires every Provider Call to carry the whole Prompt Projection and to rely on no conversation state held elsewhere. Starting `claude` for each call would meet that rule, but every tool result would then resend the history as text.

## Decision

- **The Session stays the only source of truth.** The provider keeps at most one Claude Process per Session, in memory, as a cache of what `claude` has already been told. Nothing depends on it surviving: losing one at any time loses no conversation.
- **Every call still carries the whole Prompt Projection.** The provider compares it with what the process has seen. If they agree, it sends only what is new (tool results, new user text, or both). Anything else, a doubt included, starts a new process and sends a History Replay.
- **A process is bound to how it was started.** A different model, effort, directory, environment, system prompt or tool list means a new process. A Mode switch is one of these.
- **The stream owns the process while a call runs** and gives it back only at `Done`. Cancel drops the stream, which stops the process (a SIGTERM, so that a login it has just refreshed is saved, then a kill of its group after 3 seconds; the drop does not wait), and the next message replays. A cancel while tools wait comes after `Done`: the process stays, matches nothing any more, and goes at the next message or the Session's end (at most one per Session).
- **A lost process is replaced once.** If a kept process fails before it has replied, the same call starts a new one and replays. This covers a process that died between calls and a tool call Claude Code gave up on (by its documentation, its limit is about 28 hours). Once any reply has come out, or if a new process fails to start, the call ends with the error.
- **Reviews never touch it.** An Auto Approval review gets a process of its own for one call.
- **The process ends with its Session.** A call that finishes later has nowhere to leave one.
- **An idle process is closed after 5 minutes.** One waiting on tools is never closed by time, since its tool call may wait for the user as long as they like.

### Git reads in an untrusted folder

`claude` runs in the Workspace Root, trusted or not, because its own prompt names the directory it runs in. Its git text is switched off, but a few reads remain in a repository: `ls-files`, `remote`, `remote get-url` and `config --get remote.origin.url`. ADR-0018 keeps Miso's own git out of untrusted roots because a planted config can run code. These reads are accepted because Claude Code turns off hooks, `core.fsmonitor` and lazy fetch on them. A repository planted with hooks, fsmonitor, filters, aliases, pagers and a credential helper ran nothing on 2.1.340 or 2.1.350. Miso refuses a Claude Code older than 2.1.340.

## Considered Options

- **A new process and a replay for every call:** rejected. It fits ADR-0010 as written, but each tool result would resend the history and probably lose the prompt cache, which costs plan allowance.
- **Claude Code's saved sessions and resume:** rejected. They keep tool history in its native form, but add a second record of the conversation that can disagree with the Session, and far more code.
- **Interrupt and live model change:** rejected for now. They would save replays on cancel and on a model switch, at the cost of draining a half-finished reply correctly. Worth adding if replays prove expensive.
- **The official SDK in a sidecar:** rejected. It needs Node beside Miso's one binary. Miso follows protocol changes itself instead.
- **An empty directory for untrusted roots:** rejected. It avoids git, but tells Claude the wrong directory.

## Consequences

- Restart, resume, cancel, errors, provider switches and compaction need no special case: each ends in a replay.
- A replay turns earlier assistant and tool messages into text, resends the history and drops Claude's reasoning, which is never stored in a replayable form.
- A live conversation holds a `claude` process and its memory.
- A stop that Miso handles sends each `claude` a SIGTERM, as a drop does, but waits for none and kills no group. After a `kill -9` of Miso, one that is writing an answer first takes the rest of it, which counts against the plan. One waiting on a tool call ends in a few seconds.
- The comparison must stay strict. A false match lets Claude answer a conversation the user does not see; a false mismatch only costs a replay.
- The exception covers this provider only. An API that can take the whole history still follows ADR-0010.

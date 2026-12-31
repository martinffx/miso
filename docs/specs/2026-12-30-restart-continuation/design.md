# Restart Continuation

## Problem

- A Daemon restart (`/restart`, `miso auth`, a crash, and soon an update) ends a turn that is
  mid-answer or mid-tool as Interrupted. The agent stops until someone prompts it again.
- It affects anyone with a running agent, most of all one with no Client attached.
- ADR-0015 says the new Daemon continues the turn; `2026-12-01-agent-daemon` deferred that. Automatic
  updates that apply immediately depend on it.

## Scope

- **In scope:** continuing cut-off turns of roots and Subagents after any Daemon stop, with or
  without a Client; rerunning `read` and `skill`; a login shell environment; a crash-loop limit.
- **Out of scope:** update checks, downloads, binary replacement and TUI re-exec (the auto-update
  spec); shell commands that survive a restart; starting the Daemon at login; reviving `miso -p`.

## User Stories

- **US-1 (must): a restart doesn't stop my agent.**
  - Given a turn mid-answer, when the Daemon restarts, then it continues with a new Provider Call.
    The partial answer may be lost.
  - Given a turn with some tool results in, then those are kept and only unfinished calls recover.
  - Given an attached Client, then it reconnects as today and shows the turn running.
- **US-2 (must): work continues with no Client attached.**
  - Given several running Sessions, when a new Daemon starts, then each continues without being
    opened, at most 4 starting at once.
  - Given a turn that ended with a follow-up queued, then the follow-up is sent.
  - Given a Session whose turn ended with nothing queued, or that was cancelled, or cut off before
    this feature, then it is not woken.
  - Given no Client, then tools use a login shell environment from the Session's Launch Directory. If the
    shell fails or takes over 5 seconds, the Session waits for a Client, which brings its own.
- **US-3 (must): effects aren't repeated blindly.**
  - Given a running `read` or `skill` call, when cut off, then it reruns.
  - Given a running `shell`, `write`, `edit`, MCP or any other call, then it does not rerun, and the
    model is told it may have partially run.
  - Given a User Shell Call (`!`), then it is Interrupted and not rerun.
  - Given a planned stop, then running shell commands are ended.
- **US-4 (must): my decisions stay mine.**
  - Given an unanswered approval or question, then it is asked again when a Client attaches.
  - Given a call approved but not started, then it passes the permission gate again.
  - Given a turn I cancelled, then it never continues, even if Miso stops while the cancel is still
    ending its tools.
- **US-5 (must): Subagents continue.**
  - Given a running Subagent, then it continues the same Assignment and main gets one result for it.
  - Given a Subagent that cannot be reopened, then it settles Interrupted as today and main goes on.
- **US-6 (must): a crash loop ends.**
  - Given work cut off 5 times in a row without progress, then the turn ends Interrupted with
    "Stopped after 5 restarts without progress."
- **US-7 (should): I can see what happened.**
  - Given a continued turn, then "Continued after a restart" shows beside it until it makes progress.

## Constraints

- One recovery path for crashes and planned stops (ADR-0015, crash-only).
- Approval authority is never restored (ADR-0011).
- Environment values are never written to disk or logged.
- 1000 lines per file (ADR-0003). `sessions.rs` has 920, `work.rs` 900, `event.rs` 877.
- v0.1.0 is published. Its logs hold no `Continuation` or `Mode`: they load, but their cut-off work is not continued (decisions.md, F22).

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Which Sessions to wake | `SessionStore::list_all` probes every log (303 logs, 328 MB on one machine) and cannot tell recent from old | new: a marker per live root | US-2 |
| Open turn after a restart | `recover_open_tool_response_turns` interrupts it | modify: settle its calls and leave it AwaitingToolResponse, which already reads as ready to continue and holds the root live | US-1 |
| First answer cut off | An Assistant Turn's start is a `LiveDelta`, never logged, so the log can end with a Done User Turn | modify: return that User Turn to Ready | US-1 |
| Calls not started | Settled Cancelled | modify: admit again through the gate | US-4 |
| Whether a call started | Running is logged without waiting for the write | modify: write it before the tool runs, at `acknowledge_started` in `work.rs` | US-3 |
| What the model is told | HTTP providers drop `PromptTurn::Stopped` | modify: project a call interrupted in a continuing turn with its output | US-3 |
| Shell commands at exit | They have a process group, but the Daemon's exit runs no destructors; only MCP groups are swept (`stop_all_servers`) | modify: sweep shell groups too | US-3 |
| Parked root closing | `StopPoint::Shutdown` interrupts its turn | modify: an unattended close leaves a parked turn open | US-4 |
| A stop still in progress | Cancel holds its events until its tools have ended, so a crash meanwhile leaves the turn open in the log | modify: log the stop first | US-4 |
| Subagents | `recover_children_in` settles them Interrupted; `launch.rs` `restart` opens only a new Assignment | modify: reopen the open Assignment | US-5 |
| Environment | `ClientEnv`, sent by a Client at `open` | new: a login shell source | US-2 |
| Repeated cut-offs | None | new: a logged count | US-6 |

Prior art, read in source:
- **pi** (6549fef836) saves every step, so crashes and planned restarts recover alike. Its server
  starts each pending session, 4 at a time. A tool reruns only if declared replay-safe. The restart limit is 5.
- **Codex** (fbcfc5c19f) lists running root threads in a file at a managed shutdown, then starts a
  new turn that says to check the current state before repeating actions. It continues neither
  crashes nor Subagents.

## Architecture

1. When a root goes live, the Daemon writes its marker. It removes the marker when the root closes.
2. A new Daemon binds its socket, then reads leftover markers in the background, 4 at a time.
3. For each, it reads the Session Log. If nothing was cut off, it deletes the marker.
4. Otherwise it reads a login shell environment and opens the Session through `SessionRegistry`, as
   a Client does. If a Client opened it first, the Daemon joins that root. Its own seat is given up
   once the root is live; executing work then holds the root.
5. Recovery decides Session Events, the loop admits the reopened calls, and the turn continues.

| Component | Where | Job | Tested through |
|---|---|---|---|
| Continuation rules | new `crates/core/src/types/continuation.rs` (pure) | Decide what was cut off and the events that settle it | Session in, events out |
| Readmission | new `crates/agent/loop/src/agent_loop/resume.rs` | Send reopened calls through the scheduler and gate | The loop with a fake Provider |
| Markers and resume pass | new `crates/daemon/server/src/sessions/resume.rs` | Track live roots and wake cut-off ones | A real registry, temporary folder and fake Provider |
| Login environment | new `crates/daemon/server/src/login_env.rs` | Run the shell and parse its output into a `ClientEnv` | A fake shell script |

| State in the log | Recovery |
|---|---|
| Sent User Turn, no answer logged | Ready, so it is sent again |
| Queued User Turn (Ready) after an ended turn | Sent, as when a Session is opened today |
| Fresh Assignment, no answer logged | Starts again |
| Streaming, with tool calls logged | Keep results, cancel calls not started, treat running calls as below, continue |
| Awaiting tools: `read` or `skill` running | Pending, then admitted again |
| Awaiting tools: any other call running | Interrupted |
| Awaiting tools: Pending, AwaitingApproval, Reviewing or Approved | Pending, then through the gate again |
| Awaiting tools: question or plan review asked | Left open |
| User Shell Call running | Interrupted and Recorded, as today |

### Stopped or restarted

A stop is something the user asked for, and is logged. A restart is the absence of that record: the
Daemon writes nothing about it, so a crash, an update and `/restart` look the same.

| What happened | In the log | On the next start |
|---|---|---|
| Cancel (root or Subagent), finished | Turn Interrupted (`UserStop`) | Nothing continues |
| Cancel, cut off before it finished | Turn open, `Continuation` is `Stopped` | Recovery finishes the stop |
| `/clear` with no other Client | `Stopped`, then turn Interrupted | Nothing continues |
| Provider failure after the answer began | Turn Interrupted (`ProviderFailure`) | Nothing continues |
| Provider failure before the answer began | User Turn back to Ready | It is sent, as a queued message is |
| Turn ended, no follow-up queued | Turn Finalized, no Ready User Turn | Stays idle |
| Turn ended, follow-up queued | Turn Finalized, then a Ready User Turn | The follow-up is sent |
| Crash, update, `/restart`, `miso auth`, or a signal to the Daemon | Turn open, not `Stopped` | Continues |
| Unattended close while waiting on an approval or question | Turn open, not `Stopped`, no marker | Not woken; asked again when opened |
| Quitting the TUI | Nothing; the Daemon keeps working | Not a stop |
| Any of these, in a log with no Mode (v0.1.0) | Turn open or message unsent, no Mode | Ended with an error; a new message goes on |

`Stopped` is written before any tool is ended. A stop of main covers its running Subagents, each in its
own log. An unattended close leaves its parked Subagents' turns open too. Turns that earlier versions closed as Interrupted (`Restart`) are closed, so they never continue.

### Boundaries

Which tools rerun is one rule in core, not a per-tool setting. The same rules serve roots and
Subagents. `/clear` still stops the old Session's work for good when no other Client holds it, and
`miso -p` hosting its own Server writes no markers and runs no resume pass.

| Existing module (lines) | Gains |
|---|---|
| `crates/daemon/server/src/sessions.rs` (920) | Two calls into `resume.rs` |
| `crates/daemon/server/src/process.rs` (277) | Starts the resume pass after binding |
| `crates/agent/loop/src/agent_loop/work.rs` (900) | The writes before a start and a stop, and an unattended close that leaves a parked turn open |
| `crates/agent/session/src/live_session.rs` (848), `live_session/children.rs` (199) | Call the new rules |
| `crates/agent/loop/src/subagents/launch.rs` (410) | Reopens a Subagent on its open Assignment |
| `crates/core/src/projection.rs` (563) | Projects interrupted calls of a continuing turn |
| `crates/core/src/types/event.rs` (877) | The `Continuation` field and its fold |
| `crates/agent/tools/src/mcp/process_group.rs` | Covers shell commands as well |

## API Design

- No new requests. Clients reconnect and attach as today. The `MIN_SUPPORTED` note in
  `crates/daemon/client/src/protocol.rs` lists `SessionField::Continuation` (see `miso-f39`).
- The model reads, for a call that a restart interrupted, however its turn ends later: "Interrupted by a restart of Miso.
  It may have partially run. Check the current state before repeating it."
- Turns the user stopped are projected as today.
- Login shell: `$SHELL -l -i -c`, then `-l -c` if that fails, within 5 seconds in total. It has no
  terminal, starts from a minimal environment and changes into the Launch Directory inside the
  shell, so directory hooks run. Variables return NUL-separated over a private pipe.

| Failure | Result |
|---|---|
| Marker unreadable, or its Session or folder is gone | Warn and delete it |
| Marker cannot be written | Warn; the Session runs but will not wake by itself |
| Login shell fails | Keep the marker; the next Daemon or Client tries |
| Session Log locked by another process | Skip it and keep the marker |
| Log write before a tool start fails | The tool does not run; the call fails with the write error |

## Data Model

- **Marker:** `sessions-live/<session-id>.json` beside the Session Store, 0600 in a 0700 folder,
  written atomically: `{"workspace_root": "...", "launch_directory": "..."}`. It never holds
  environment values or conversation text.
- **`SessionField::Continuation`** in the Session Log, one enum so that a stopped Session cannot also
  be counting restarts. A log without it reads as `Allowed { cut_offs: 0 }`.
  - `Allowed { cut_offs }`: recovery adds 1 when it continues work. It returns to 0 when an
    Assistant Turn is Finalized, a new User Turn is added or an Assignment opens; a settled tool
    call is not progress.
  - `Stopped`: written when the user stops the work, before anything is ended. A new User Turn, an
    opened Assignment, or a message or Delegated Result being sent to the model returns it to
    `Allowed { cut_offs: 0 }`. A message queued before the stop is not new, so after a
    restart it is held. Leaving Plan Mode, dismissing a plan or a reload that leaves Plan Mode saves
    it while the turn ends and lifts it after, since the Subagents go on.
  - `GivenUp`: written by recovery on the fifth cut-off. It holds and lifts as `Stopped` does.
- On the fifth cut-off in a row, recovery ends the turn Interrupted (`Restart`) and does not continue.
  If no answer had begun, it logs an empty Assistant Turn ended that way, so the prompt is not sent again.
- No migration. Logs of old Sessions have no marker, so they are never woken. Opening one by hand
  ends its cut-off work, because its log does not say which Mode the work ran in.

## Trade-offs

- **A shutdown list, as in Codex:** smaller, but misses crashes and Subagents.
- **Durable tasks, as in pi:** more precise, but replaces the loop and log for little gain, since the
  log already holds finished steps.
- **Scanning every log:** needs no marker, but is slow and would wake old Sessions.
- **Saving the environment to disk:** exact, but leaves secrets in a file.

Known limitations:
1. A cut-off answer's partial text is lost, and that Provider Call is paid for twice.
2. Variables set by hand in the original terminal are missing in a Session woken with no Client. It
   keeps the login shell environment until it closes, even if a Client attaches.
3. After a crash on macOS a shell command may still run while the agent continues.
4. A tool that finished just before a crash may be reported as possibly partial.
5. Each non-rerunnable tool call waits for one small log write.
6. Agents can spend tokens after a restart with nobody watching.
7. A crash in the instant between a Cancel arriving and `Stopped` being written loses the Cancel, and
   the turn continues. The user has not been told it stopped.
8. Stopping the Daemon itself (Ctrl-C on `miso daemon`, or `kill`) is a restart. To stop work for good,
   cancel it first.
9. A crash after the last words of an answer appear but before Finalized is written leaves the turn
   looking cut off, so the prompt is answered again. No finished tool call is repeated.
10. After a crash with no Client, work resumes only when something starts the Daemon.

Decisions to amend during implementation: ADR-0015 (recovery may rerun `read` and `skill`; a new
Daemon resumes work itself), ADR-0020 (a restart no longer ends an Assignment), and the recovery and
Client Environment entries in `CONTEXT.md` and `crates/agent/CONTEXT.md`.

## Open Questions

None blocking. To verify while building: whether bash login shells load direnv or mise (zsh does,
through `chpwd`), and what the log write before a tool start costs.

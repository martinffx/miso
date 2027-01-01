# Session Cache and Transcript Windows

Ticket: `miso-b86w`.

## Problem

Both `miso -c` and `miso --resume <id>` can fail with "could not open the session: the answer is over the line limit". The observed Session has an 8 MiB root log and 43 Subagent logs, about 115 MiB on disk.

`attach` answers with one line holding the whole root and the whole of every Subagent, finished ones included. A line over 64 MiB is replaced by the error above. Attaching again builds the same line, so the Client cannot recover. A Client that falls behind also recovers through `attach`, so a Session that is already open can be lost the same way.

The same design wastes memory:

- The Daemon replays every Subagent log when it opens a root, and keeps every Subagent's Session until the root closes.
- Each attach reads every finished Subagent's log again.
- The UI holds and lays out every turn, though it draws only the visible rows.

The failure is traced from the code and has not been reproduced with synthetic data yet. The encoded size has not been measured.

## Scope

**In scope**

- The UI asks for the turns it needs, for a root or a Subagent, and drops those it stops using.
- Each Agent loop drops its Session's history when nothing has used it for a while, and reads it back from the Session Log.
- Find runs in the Daemon over the whole Session Log.
- `flush_on_exit`, `miso acp` and `miso -p` work without a full copy of every Session.

**Out of scope**

- Compaction.
- A log index, checkpoints or any other change to the log format.
- A memory limit across Sessions.
- Splitting one turn over several replies.
- Support for v0.1.0 Clients and Daemons.

## User stories

**US-1: Resume a large Session (must).** As a user, I want to continue or resume a Session however much its Subagents hold.

- Given a root and Subagents that together exceed the line limit, when I continue or resume, then the Session opens with every readable Subagent listed.
- Given that Session is open, when my Client falls behind, then it recovers without a reconnect loop or lost updates.
- Given a finished Subagent whose log cannot be read, when I open the root, then the root still opens.

**US-2: Open a Subagent on demand (must).** As a user, I want a finished Subagent's Transcript loaded only when I view it.

- Given a running Subagent I have not viewed, then I see its activity, elapsed time and tokens, and can answer its approvals and questions.
- Given a finished Subagent, when I view it, then its latest turns load.

**US-3: Read long history (must).** As a user, I want to scroll through any Transcript without the UI holding all of it.

- Given a Transcript over the line limit, when I open it, then I can scroll to its start.
- Given a single turn over the line limit, then "too large to display" stands in its place and the turns around it can be read.
- When turns load or drop, or I resize or change Verbosity, then my reading position does not jump.
- When I copy a selection that spans turns no longer loaded, then I get all of it.

**US-4: Find across all history (must).** As a user, I want Find to search the whole Transcript, loaded or not.

- Given a match in unloaded or collapsed content, when I jump to it, then it loads, opens and shows.
- Given a tool call that was logged several times, then its text is counted once.
- When I keep typing, then the earlier scan is cancelled.

**US-5: Low memory when idle (must).** As a user with many terminals open, I want unused history to leave the Daemon's memory.

- Given a Session unused for the TTL, then its history is released, while its MCP connections and log lock stay.
- Given work in progress or unflushed writes, then its history is not dropped.
- Given a Session waiting only on my approval or answer, when its history has been dropped, then my reply loads it and takes effect.
- When I send a message after the history dropped, then the model gets the full history.

**US-6: Keep the full record elsewhere (must).** As a user, I want exit printing and editors to lose nothing.

- Given `flush_on_exit`, when I quit, then the whole Transcript prints. If the Daemon cannot be reached, the loaded part prints with a line saying that earlier history is missing.
- When an editor loads a thread, then it gets every Subagent's full Transcript.

**US-7: Upgrade clearly (should).**

- Given a v0.1.0 Daemon still running, when I start the new version, then I am told to restart it.

## Constraints

- The 64 MiB line limit and all stored history stay as they are.
- A model call resends the whole history, so a working agent keeps its full Session in memory.
- A Session Log can only be replayed from its first line. Later events name turns and items created earlier.
- ADR-0015 governs the Protocol. This release removes a shape older peers need, so it raises `MIN_SUPPORTED`.
- Source files stay under 1000 lines. `live_session.rs` (848), `agent_loop.rs` (872) and `remote.rs` (810) have little room, so new state goes in new modules.
- The work ships as a stack of PRs. Each works and can be reviewed on its own, and the resume fix comes as early as possible.

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Starting a Client | `attach` sends a `Snapshot` with every `ChildSnapshot` | modify | US-1 |
| Reading history | None: the Client already has all of it | new: `turns` | US-2, US-3 |
| A loop's history | `LiveSession` holds the Session for its whole life | modify | US-5 |
| The Feed's Session copy | `FeedState.session`, read by `attach` outside the loop | delete | US-5: a second copy would keep the history alive |
| The root's Subagent copies | `LiveState.children` holds whole Sessions and never drops them | delete | US-1, US-5 |
| A finished Subagent's state | The coordinator's `Settled` record | reuse | US-2 |
| A Subagent's name and outcome | `Turn::DelegatedResult` in the root | reuse | US-1 |
| Finished Subagents' usage | Absorbed into the root's totals | reuse | Totals stay right |
| Crash recovery | Replays every Subagent log | modify: scan first | US-1, US-5 |
| Folding updates | `Session::fold` needs every turn named | reuse in the Daemon, new window fold in the Client | US-3 |
| Scroll position | `Anchor` with a turn index, clamped to the total height | modify | US-3 |
| Find | Steps over the laid-out text of every turn | modify | US-4 |
| Selection | Pins a whole Session and names entries by index | modify | US-3 |

Facts from the local Session Store that shaped the design: the largest log is 25 MB with 25 turns, and the largest turn is about 8 MB of log lines over 2,234 events. The largest single line is 315 KB.

## Architecture

### Ownership

One Agent loop owns each Session it runs, and every read of that Session is a message to it. A root's loop also owns its Subagents. It passes a request on to a running Subagent's loop, and answers for a finished one itself. No lock, lease or shared cache is needed.

A Subagent is a Session with a parent. The UI reads it with the same request it uses for the root.

### Session Cache

One module in `miso-core` serves the Daemon and the UI. It holds the turns of one Session, says which are missing, and drops what has not been used within a TTL. It does no IO: it reports what to load, and its owner loads it and hands back the result. Time is passed in, so tests need no waiting.

| | Daemon | UI |
|---|---|---|
| Source | The Session Log | The `turns` request |
| Loads | The whole Session | The turns asked for |
| Keeps while | Work runs or writes are unflushed | Turns are near the view or part of the live end |
| Changes | Written to memory and the log | Applied from updates |

**Access resets the TTL.** In the Daemon, access means a model call, a running tool, a write, a `turns` request or a message to the agent. A Client that is only attached does not count.

**The live end is never dropped by the UI.** It runs from the last active Assistant Turn, or the last turn when none is active, to the end of the Session. Streaming text, open tools, approvals and questions are therefore always held.

**Complete and partial history are different types.** The Agent loop gets a complete `Session` or nothing. The UI gets a **Window**, which is not a `Session`, so code that needs full history does not compile against one.

### Daemon: a loop's history

History is `Loaded`, `Loading` or `Unloaded`, as an enum (ADR-0003). `LiveSession` delegates to a new module that owns this state.

- **Unload:** after 60 seconds without access, with no work running and no unflushed writes, the loop drops the history.
- **Load:** the replay runs on a blocking thread and returns to the loop as a message. The loop keeps answering cancels and other messages meanwhile. Requests that need history wait for that one load, in order.
- **A failed load** refuses the waiting requests with the log's error and leaves the history `Unloaded`. The next access tries again.

What stays in memory is everything except turns:

- usage, todos, plan, settings and pending restorations or continuation
- live state that is never logged, such as Mode, the last error and the Context Breakdown
- open approvals and questions, in the form the Client needs to draw them
- the log position, the request replies and whether the Session has turns

The last one matters because a root with no turns has its log deleted. An unloaded root must not look like one.

A Session parked on an approval or question is not executing, so it can unload. The reply loads the history first, then takes effect.

`FeedState.session` goes. A follower starts from the loop's reply instead. The debug check that a log replays to the Session in memory runs at unload as well as at close.

### Daemon: Subagents

The root stores no Subagent Session and no summary of one.

- **Running:** its own loop holds its Session and answers for it.
- **Finished:** the root's loop loads its log, answers, and drops it after the TTL. Loads of different Subagents are independent.
- **Messaged again:** its own loop starts, as today (ADR-0020), and the root drops any copy it had loaded.

Code that reads `LiveState.children` today uses the coordinator's records, the running Subagent's loop or the root's own turns instead. A finished Subagent's error comes from its `RunOutcome`.

**Recovery.** Opening a root streams once through each Subagent log. The scan reads only the lines that open or settle an Assignment, and compares the last one with the results the root holds. A Subagent needs recovery if its last Assignment is open, or if the root lacks that result. Each such log is replayed, settled and imported as today, one at a time. Nothing from the scan is stored.

The root's history alone is not enough for this. The `subagent` call's receipt is written when the call completes, so a crash during a launch can leave a Subagent log whose ID the root never recorded.

An unreadable Subagent log is skipped with a warning, as today.

### Daemon: Server

The Server turns `attach` and `turns` into messages to the root's loop and no longer reads Subagent logs. `Follow` still merges the root's updates with those of running Subagents. It still sends a Subagent's last updates before the root's `ChildEnded`.

Find bypasses the loop and the cache. The Server flushes the log, then streams through the file on a blocking thread.

### Client: Window

The Window holds the live end, the other loaded turns and the Session's state without turns. It lives in `miso-client`, so the UI, `miso acp` and `miso -p` share its rules.

- An update to a loaded turn changes it. An update to a turn that is not loaded is ignored, where today it forces another attach.
- A new turn joins the live end.
- Each loaded turn records the log position it was read at, and a line at or before that position is not applied to it again.
- While a `turns` request is in flight, the Window keeps the updates it receives. When the reply arrives, it applies those later than the reply's position to the new turns. Nothing is lost between the two.

After `Lagged`, the Client attaches again and asks for the turns around its current view.

### UI: Transcript

- Viewing a Session asks for its last 30 turns. Scrolling near the edge of what is loaded asks for 10 more in that direction. A line marks the edge while they load.
- Turns far from the view are dropped after the TTL. Their layout and highlighting go with them.
- The scroll position names an item and a place in it, not a row total or a turn index. Loading above the view leaves the drawn rows where they are.
- "Back to bottom" returns to the live end, which is always held.
- A selection names its ends by item. Copying asks for any turns between them that are not loaded.
- Checks for new output look at the live end, so loading older turns does not count as new activity.
- The Interrupted marker names its turn by ID rather than by its ordinal.

For each running Subagent, the UI asks for its last 30 turns like any other Session. That gives the Agent Row, its progress and its prompts. `turns` also brings the Subagent's usage, which the totals need.

### UI: Find

The query goes to the Daemon 150 ms after the last keystroke. Matches in the loaded turns show at once, and the full count replaces them when the scan ends.

- Find matches stored text at any Verbosity: prompts, answers, reasoning, tool calls, tool output, Delegated Results and Delegated Messages. Case is ignored, as today.
- The scan keeps the latest version of each turn and item, and leaves out removed turns.
- Text still streaming is not in the log. The UI searches it and adds its matches to the count.
- Jumping to a match loads the turns around it and opens whatever hides it. The UI highlights the query in the drawn item. If formatting splits the match, it shows the top of the item.

### Other Clients

- **`flush_on_exit`** asks for turns from the start, prints each reply and drops it.
- **`miso acp`** loads each Session in the thread the same way, one Session at a time.
- **`miso -p`** follows the root and running Subagents. It does not load finished ones.

### What existing modules gain

| Module | Change |
|---|---|
| `agent/session/src/live_session.rs` | Delegates to the history module |
| `agent/session/src/live_session/attach.rs` | Loses its Session copy |
| `agent/session/src/live_session/children.rs` | Scans before it replays |
| `agent/loop/src/agent_loop.rs` | Handles `turns` and the idle timer |
| `agent/loop/src/agent_loop/root_subagents.rs` | Answers for finished Subagents, and stops storing copies |
| `core/src/types/live.rs` | Loses `children` |
| `daemon/client/src/protocol/message.rs` | Gains `turns` and `find`, and loses `ChildSnapshot` |
| `daemon/server/src/server/{attach,follow}.rs` | Shrink |
| `ui/store/src/agent/remote.rs` | Uses the Window |
| `ui/components/src/transcript/{position,search,selection,cache}.rs` | Name items by ID and lay out loaded turns only |

### Testing

- **Session Cache:** load, access, expiry and retention, with time passed in.
- **Agent loop:** through Commands and updates, with a fake clock. After the TTL no holder of the history remains, checked with a weak reference to a turn. The next model call receives the full history. A cancel is answered while a load is running.
- **Recovery:** a crash during a launch, after an Assignment opened by a follow-up message, and after a Subagent settled but before the root imported its result.
- **Server:** continue and resume a root whose Subagents together exceed a small injected line limit, then follow updates. This is the regression test for the ticket. `Lagged` recovery is tested over the same limit.
- **Window:** updates that arrive before, during and after a `turns` request, and updates to turns that are not loaded.
- **Transcript:** drawn frames before and after turns load, drop, resize or change Verbosity.
- **Find:** repeated versions of an item, removed turns, cancelled scans and a match in collapsed output.

## API design

All messages follow the Protocol's existing JSON-RPC form.

### `attach`

Keeps its request. The reply holds:

- the root's state without turns, with its live state as today
- its Subagents, each with ID, name, label, colour and either `running` or its outcome
- the log position

The list is built for the reply from the root's turns and the coordinator's running Subagents, and is not stored. It exists because the last 30 turns may not name every Subagent.

### `turns`

```text
turns(session_id, last n)
turns(session_id, n before <turn id>)
turns(session_id, n after <turn id>)
turns(session_id, n around <turn id>)
turns(session_id, first n)
```

The reply holds the turns in order, whether more exist on each side, the log position and the Session's state without turns.

- **Following:** for a running Session, `last n` also starts its updates from the reply's position. The loop takes both in one step, so nothing falls between them. When a Subagent starts, or starts again, the Client sends this request for it.
- **Size:** the Daemon stops adding turns once the reply reaches about 1 MiB, but always sends at least one. It drops those furthest from the requested place. The Client asks again if it needs more.
- **Oversized turn:** a turn that cannot fit in one line is sent as a marker with its ID.
- **Errors:** an unknown Session, an unknown turn and an unreadable log each have their own error. After an unknown turn, which can happen when a turn is removed, the Client asks for the last turns.

`last n` and `first n` must be at least 1, and the Daemon caps `n`.

### `find`

```text
find(session_id, query)
```

The reply holds the exact total and up to 1,000 matches, newest first. Each match has its turn ID, item ID and place in the stored text. A new `find` from the same Client cancels the one before, which is answered as cancelled. An empty query is refused, as is one over 1,024 bytes, today's limit.

### Updates

Session Updates keep their format.

### Compatibility

`MIN_SUPPORTED` rises to the release that ships this. An older Daemon must be restarted once, and older terminals reopened. The existing version check tells the user.

## Data model

There are no changes to the Session Log, no new files and no migrations. The Session Cache, the Window and the Subagent list exist only in memory.

### Terms

To add or change in the owning `CONTEXT.md` with the code that introduces them:

- **Session Cache** (`CONTEXT.md`): the turns of a Session held in memory while they are in use, and read again from their source when needed.
- **Window** (`crates/ui/CONTEXT.md`): the part of a Session's turns a Client holds.
- **Live end** (`crates/ui/CONTEXT.md`): the turns from the last active Assistant Turn to the end, which a Window always holds.
- **Snapshot** and **Replica** (`crates/agent/CONTEXT.md`): change, because a Client no longer holds a whole Session.

An ADR should record that a loop may drop its history and that a Client holds a Window. It amends ADR-0011, ADR-0013 and ADR-0015.

## Trade-offs

| Choice | Instead of | Why | Cost |
|---|---|---|---|
| Each loop owns its cache | One cache shared by all Sessions | One owner, so no leases | No total memory limit |
| Request by turns | Pages by bytes | Simple, and the same for roots and Subagents | Sizes vary, so replies need a cap |
| Replay the whole log on a miss | A log index | No log format change | A wait on first access after the TTL |
| Drop only the history | Stop the idle Agent | MCP connections and the lock survive | A larger change to the loop |
| Find scans the log | The UI searches drawn text | Covers all history with little traffic | Also matches text hidden on screen |
| Scan logs for recovery | Save a summary beside each log | No second stored form to keep in step | Opening a root reads every Subagent log |
| Raise the minimum version | Keep both paths | One path to build and test | One restart on upgrade |

**Known limits**

- A single turn over 64 MiB cannot be displayed. While it runs, its approvals cannot be answered from the UI, and it can only be cancelled.
- Find steps through the newest 1,000 matches only, though the total is exact.
- A working agent holds its full history in memory.
- Loading a thread with many Subagents in an editor stays slow, because each log is replayed.

**Starting values:** TTL 60 seconds, 30 turns on opening, 10 on scrolling, 1 MiB per reply, 150 ms before Find. All are constants, not settings.

## Open questions

No product questions are open. Three things are to be measured during implementation:

1. Reproduce the resume failure with synthetic data, and record the encoded size beside the size on disk.
2. Time the replay of a 25 MB log. If the wait is noticeable, lengthen the TTL before considering an index.
3. Measure the Daemon's memory before and after the TTL, with a root and Subagents the size of those in the ticket.

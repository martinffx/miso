# Decisions

Decisions made while the plan was carried out. A resumed run reads this file before it selects tasks.

## Run policy: cap on retries and review rounds

- **Answer:** At most 2 review rounds per PR, counting rounds after the follow-up pass, and at most 2 retries of the same task, test or operation. Blocking findings from round 2 are fixed and tested without a third review. The PR body says so and lists anything still open. Work that is out of retries is marked blocked, and independent work continues.
- **Why:** The user set the cap of 2 after approving the run. It replaces the uncapped policy in the authorization.
- **Source:** The user, during batch 1 on `fix/resume-large-sessions`.

## Run policy: watch subagents for loops

- **Answer:** While a subagent runs, the coordinator checks the worktree about every 5 minutes: which files changed, when, and whether the diff moves forward. Two checks in a row with no change, or the same lines changed back and forth, count as a possible loop, unless a build or test run explains it. The coordinator then sends one message that names what is stuck and the next concrete step. If the next two checks show no progress, it stops the subagent, keeps the partial work and starts a fresh one with what was learned. That counts as a retry under the cap above. Read-only subagents leave no trace in the worktree, so they are asked for a status instead.
- **Why:** The user asked for it. The coordinator cannot see a subagent's reasoning, so file progress is the available signal.
- **Source:** The user, during batch 1 on `fix/resume-large-sessions`.

## T1: its file list covers the client protocol and the Server, but every Client reads `Snapshot.children`

- **Answer:** Keep the order T1, T2, T3, and widen T1's files. T1 replaces `Snapshot.children` with `subagents: Vec<ListedSubagent>` (a new wire name) and keeps `ChildSnapshot` as the `subagent` reply. A pure loader in `crates/daemon/client/src/follow/load.rs`, driven by a new `Client::attach`, requests every listed Subagent, so the UI, `miso acp` and `miso -p` still start with all readable Subagents loaded. It holds other messages in order until each request is answered, drops held updates of a Subagent once its reply arrives, and logs and skips a refused load. T2 takes the UI off the loader, then T3 deletes it.
- **Why:** The workspace must compile and pass at each commit. `Client::call` drops unrelated messages (`client.rs:363`), so it cannot load during an attach. Loading late would make `miso -p` treat old items as new (`activity.rs:26`).
- **Source:** `fix/resume-large-sessions`, batch 1, before T1.

## T1: what the `subagent` request does around a Subagent's end and next Assignment

- **Answer:** `subagent { session_id: <root>, subagent_id }` answers with one `ChildSnapshot`. Errors reuse existing variants: `InvalidRequest` before `hello`; `NotLive` when the root is not the followed one or its follow has sent `Lagged` or `Closed`; `NotFound`; `Corrupt`; and `Io`, also for a reply over the line limit.
  - A Subagent listed as running sends nothing until it is requested. One announced by `ChildStarted` after the attach is still joined automatically. This also meets T2's "when it is announced": the Client marks it loading and the join fills it.
  - The Server handles the request inline with the follow. It takes the Snapshot and the subscription under one lock, or reads the log when no feed exists. A new follow replaces any earlier one for that Subagent, steps and queued messages of the old one are dropped, and the reply is written before later updates. A failed request leaves the existing follow as it was. A reply over the limit ends that Subagent's follow only.
  - `ChildEnded(n)` is held only while the follow is on Assignment n or earlier. Otherwise it is sent at once. Today it waits for Assignment n+1 to end, which parks the root's updates.
  - The UI ignores an end that is older than its copy's Assignment, and settles a copy whose log is unsettled when the root has ended it.
- **Why:** `FeedHandle::attach` subscribes and copies under one lock (`live_session/attach.rs:157`). The unconditional hold is at `follow.rs:194`. Deltas share a line's sequence, so only a takeover prevents duplicates.
- **Source:** `fix/resume-large-sessions`, batch 1, before T1.

## T1: fields of a listed Subagent

- **Answer:** `ListedSubagent { session_id, definition, label, color, assignment_number, state }`, where `state` is `Running { usage }` (the open Assignment only) or `Ended { outcome }`. `assignment_number` is an addition that the `ChildEnded` rule needs. The list comes from the same root Snapshot as the reply: live copies first, then Subagents known only from the root's `DelegatedResult`s, such as one whose log is unreadable. A Subagent that is both unreadable and unrecorded is left out with a warning, as today.
- **Why:** `ResultAttribution` holds every field of an ended Subagent (`delegation.rs:407`), and `usage_with_running_subagents` already uses this usage rule (`session_deciders.rs:96`).
- **Source:** `fix/resume-large-sessions`, batch 1, before T1.

## Merge of main into PR 1: viewing a Subagent while the Daemon is stopped

- **Answer:** Viewing or choosing a Subagent does not wake a Daemon the user stopped. It shows "the daemon is stopped: send a message to start it", and is asked for again once a message wakes the Daemon. The automatic `subagent` requests never count as something the user sent. A stop interrupts a `subagent` read on the Server, so the stop notice still reaches the Client in time.
- **Why:** `crates/ui/CONTEXT.md` says only a submission wakes a stopped Daemon. US-2 does not cover a stopped Daemon, which landed on main after the design.
- **Source:** `fix/resume-large-sessions`, merge of `7ab7a160`.

## PR 1, review round 1: findings left as they are

Round 1 raised 25 findings. Both blocking ones and 18 others are fixed, unless a later entry says otherwise. The follow-up pass was folded into the same fixes, so that round 2, the last one allowed, reviews all of them. These five are left:

- **Editor prompt stays open when a running Subagent cannot be loaded** (`replicas.rs`, `miso acp`). It needs a running Subagent whose Session alone is over 64 MiB. The editor can still cancel, and T15 removes this reply. Ending the thread instead would stop such a root from opening.
- **Agent List row of a Subagent that failed to load** has no failure text. The same rare trigger applies, and opening the Subagent shows the reason.
- **`Children::sync` copies each listed Subagent's outcome when a child changes.** The cost is small and unmeasured, and T8 and T18 replace this code.
- **`subagent_error` and the unlisted-copy fallback in `Children::sync`** repeat or outlive their need. T15 deletes the first and T8 the second.
- **Source:** `fix/resume-large-sessions`, review round 1.

## PR 1, review round 2: fixed without a third review

- **Answer:** Round 2 found one blocking issue: the exit summary test no longer proved that running Subagents are counted. It is fixed and tested, with the small findings beside it, and under the cap on rounds not reviewed again. One finding is left: if the Daemon refuses a load in the moment before that Subagent's end arrives, `miso -p` fails a run that would have finished.
- **Why:** That needs a refused answer (over 64 MiB or a failed read) within milliseconds of the end, and T15 removes the reply.
- **Source:** `fix/resume-large-sessions`, review round 2.

## PR 1: the secret scan matched a line of code

- **Answer:** Published. The scan before publication matched one line of `server/follow.rs` in two commits: the follow counter, a `u64` then named "token", which a later commit renames to `generation`. An earlier wording of this entry quoted that line and matched too. A hit blocks publication; this one was shown not to be a secret, and history could not be rewritten to remove it.
- **Why:** A scan of every unpublished commit, message, tree and blob, and of the merge against both parents, found no other match.
- **Source:** `fix/resume-large-sessions`, before the first push.

## Run policy: two reviews per PR, file the rest

- **Answer:** At most two reviews per PR in total: one batch review and one `code-review rq`. Only blocking findings are fixed. Everything else is filed in Beads and not fixed in the run. There is no separate simplify or follow-up pass. This replaces the earlier cap entry where they differ.
- **Source:** The user, during T7.

## PR 2: reviews and what was left

- **Reviews:** two. The batch review found one blocking bug: a root with no Client never closed once its Subagent parked. It is fixed with a test. The final review covered that fix and found nothing blocking. It was one reviewer, not the multi-agent `code-review rq`, because the user asked for less process.
- **Filed, not fixed:** `miso-b86w.27` (small findings) and `miso-dtt0` (a flaky shell test the stack does not touch).
- **Test corrected:** `a_client_attached_while_a_continued_subagent_is_starting_follows_it` failed about once in 300 runs. It assumed the Subagent is announced after the attach. With the other order forced, PR 1's code fails it too. A Client has to ask for a Subagent the attach lists, so the test now asks.

## PR 3: review

- **Reviews:** one, which found nothing blocking, so there was no second. Small findings are in `miso-b86w.28`.
- **Live end:** it starts at the earliest unsettled turn, as `crates/ui/CONTEXT.md` and T11 say. `design.md` still describes it from the last active Assistant Turn in two places; T11's definition holds.

## T13: a second `last n` for the root does not take its follow over

- **Answer:** Only a Subagent's follow is taken over. For the root, the reply is placed by its position among the updates already queued.
- **Reason:** Dropping the root's queued messages would lose `ChildStarted` and `ChildEnded`.

## T15: how replies read at different moments combine

- **Answer:** The Server sends a reply after every update it includes and before any later one. So:
  1. The last turns are asked for first. Updates before that reply are dropped, because it includes them.
  2. Later updates apply to the turns held. A change to a turn not held is dropped, because the reply that brings the turn includes it. A new turn still goes behind a first held turn that is not logged yet.
  3. Older turns go in front, nothing is replayed onto them, and a turn held twice is taken from the newer reply.
  4. The Session's state is that of the reply with no turns before it.
  5. An unknown turn, or a whole Session that does not validate, starts that Session again. Lag or close attaches again.
- **Source:** The coordinator, from T13's ordering; the implementer checked it against the code and added the exceptions. The module doc of `assemble.rs` states it.

## T14, T15: an Oversized Turn carries its header

- **Answer:** The marker holds the turn's header, not only its ID.
- **Reason:** The prompt and ownership rules read its status.

## PR 4: reviews and what was left

- **Reviews:** one full review, which found one blocking bug: the UI attached again and again while a large running Subagent streamed. It is fixed with a test that failed before. The coordinator read that fix, a change to one function, instead of sending it to a second reviewer.
- **Left:** a Subagent that starts while a Client is attached is still sent as its whole log, so T15's "no message carries a whole Session" does not fully hold. Over the line limit, the Client attaches again and loads it in parts.
- **Filed, not fixed:** `miso-b86w.29`.

## T16: Find counts stored text, not drawn text

- **Answer:** The Daemon's total counts matches in what the log stores, as `design.md` says. It can differ from the old on-screen count where the two texts differ: shell output, tool input drawn in both header and body, markdown syntax and the Assignment banner.
- **Kept from the UI:** case folding and the counting of occurrences, now shared in `miso_core::find`.

## PR 4: the secret scan matched a test value

- **Answer:** Published. The match was an `@` file reference in a test, in a field that holds such references. The same value is already on main.
- **Source:** A separate agent judged it and repeated the scan; nothing else matched.

## T17: how Find's count stays right while a run continues

- **Answer:** The Daemon's answer counts for a turn that was settled when Find asked and has not changed since. Every other turn is counted in the UI with the same counting code. So no match counts twice and no further request is needed.
- **Cancel:** The protocol has no cancel message. On leaving, the UI sends a `find` for a nil Session ID, which ends the running search and is refused without reading anything.

## PR 5: reviews and what was left

- **Reviews:** one full review, which found one blocking bug: Find stayed on "no matches" when the word streamed in after an empty answer. It is fixed with a test that failed before. The coordinator read that fix instead of sending it to a second reviewer.
- **Filed, not fixed:** `miso-b86w.30`.

## T18: a Window combines replies and updates by T15's rule

- **Answer:** The plan says updates that arrive during a request apply to its turns when newer than the reply. That predates T15. A Window uses T15's rule and shares its code: a reply already includes every update sent before it.
- **Around a far turn:** a reply that touches nothing held replaces the other older ranges, because their order is unknown.

## Main is merged into the stack, not rebased

- **Answer:** `main` gained the ACP provider while PRs 1 to 5 were open. It is merged into PR 1 and then up the stack, with no force-push. The PRs are to be merged with a merge commit, as #237 was; `AGENTS.md` otherwise asks for rebase.
- **Source:** The user, during T21, after first choosing a rebase.

## T21: the Window's ADR is 0028

- **Answer:** The plan says 0027, which `main` has since used for the ACP Session runtime.
- **Copying:** Turns still held are copied as drawn. Turns read again for the copy are the Session's current ones.

## PRs 1 to 5 are landed during the run

- **Answer:** #230, #233, #236, #238 and #239 were marked ready and merged into `main` with merge commits, in order, each with green CI. PR 6 therefore has `main` as its base. PRs 6 and 7 stay drafts.
- **Source:** The user, before T22.

## T22: answers about the turns are kept, not a second state type

- **Answer:** `LiveSession` keeps the few answers an idle pass needs from the turns, until the turns or the Session's kind change. Live-only changes still go through a draft, which shares the turns without reading them. The plan asked for a separate resident state.
- **Why:** An idle pass then reads no turns with no new type. T23 decides what stays when the turns go.
- **Also covered:** the ACP Main's own loop, which the plan predates.

## T23: what a dropped history keeps, and what a load checks

- **Kept:** the Session's state without turns, the log's last line number and the turns' IDs. A Session that waits on the user also keeps its open Assistant Turn.
- **A load checks** that the log ends at the same line and replays to the same turn IDs and the same logged state. It never writes. Turn contents are compared only in debug builds, at unload.
- **The Session Cache is not used here:** with the whole history as one unit there is nothing for it to choose.
- **`session()` stays for the loop's existing callers** and panics while unloaded. T24 keeps those callers from running then.

## T24: a loop sleeps in a stage of its own

- **Answer:** After 60 seconds without access a loop drops its history and runs only `agent_loop/asleep.rs`, until a load has succeeded. What needs the turns is held in order. The ACP Main has the same stage.
- **Access:** a request, a delivered message, a read of the loop's own turns, and any write. An attached Client, another root's config save, and a read of a Subagent are not. Attaching reads the root, so it loads.
- **The Feed's Session stays, without its turns.** The plan deletes it, but the root and the Server read a Subagent's state from it. While unloaded it holds only an open Assistant Turn.
- **Cancel:** one that stops nothing is answered during a load. One that must write waits for it.

## T25: the saving is measured on the live heap

- **Answer:** The ADR's number is 0029. For a Session the size of the reported one, the Daemon's live heap falls from 6.9 MiB at open to 1.4 MiB once idle. Resident memory does not fall, because the allocator keeps freed pages. The plan's acceptance is taken as met on the live heap.
- **The open figure is small** because finished Subagents, most of the 115 MiB of logs, already leave memory since T8 and T12.

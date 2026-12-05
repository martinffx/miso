# Unattended Decisions

Decisions the spec-loop run adopted in the human's place. Review each; revert or amend as needed.

## T11: design names the applier `Session::live(&LiveChange)`, but `Session::live(&self) -> &LiveState` already exists

- **Answer:** The applier is `Session::apply_live(&LiveChange) -> Session`; the existing `live()` accessor keeps its name. Later tasks and the protocol refer to `apply_live`.
- **Why:** Rust has no overloading; renaming the accessor would touch every reader for no gain. Stale symbol in design.md, behaviour unchanged.
- **Source:** Loop batch 1

## T12/T13 `agent_loop/submission.rs` `clear_submit_outcome`: a direct `live_mut()` write remains, and no Live Change clears preparation failures

- **Answer:** On every submission that reaches the Agent (as before), emit `LiveChange::Error(None)` and `LiveChange::PreparationFailed{submission_id, failures: []}` (an empty batch clears the last one); delete `LiveState::clear_submit_outcome`.
- **Why:** design Architecture §1 turns every live write into an emitted Live Change; the applier already maps an empty batch to `None`, so the state matches today's. A dedicated "clear" variant would change the agreed `LiveChange` contract.
- **Source:** Loop batch 1

## T10 `root_subagents.rs` / `ui/store/agent/replies.rs`: a root-answered refusal of a child's decision no longer moves the root's `TurnInputs`

- **Answer:** Accepted as is; child-addressed replies still move no root counter. Pinned with a run test showing the failure text and the interrupt hold releasing as before.
- **Why:** `release_hold` reads only turns, so the hold releases on the same events as today; the failure always writes a fresh override. Moving the counter would reopen T2's decision that a child-addressed reply does not lapse the root's overrides.
- **Source:** Loop batch 1

## T12 `root_subagents.rs` `fail_child` still uses `set_error` on the root's copy of a child

- **Answer:** Left as an in-process write to the children copy. T12's listing of `root_subagents.rs` is covered by `cancel_children → send_error`, which now emits `LiveChange::Error`. T17's `ChildEnded{outcome}` must carry the failure from `:427` (a child loop ending with `Err`).
- **Why:** design Data Model keeps the root's children copies for the in-process build only until qk46.8; `LiveChange` has no child-error variant, and adding one would change the contract.
- **Source:** Loop batch 1

## Finish review round 1, F4 (`root_subagents.rs` `names_current_turn`): a Cancel naming the turn the Client last saw is refused if a new turn started in the same frame

- **Answer (human):** A Cancel stops the active work. The root also accepts a Cancel whose named turn was superseded only by work that started after it: a just-submitted User Turn or a freshly started Assistant Turn. A stale retried Cancel is still `Rejected{TurnMoved}`.
- **Why:** plan.json preserved_behavior keeps today's interrupt behaviour in the in-process build; before this branch Esc always stopped the work.
- **Source:** Finish review round 1 (decided by the human)

## Finish review round 1, F6 (`live_session/requests.rs`): a submission settles only on its reply, which waited for the Session Log fsync

- **Answer (human):** A request's reply is sent once its batch is appended to the Session Log writer, not after the fsync. A later sync failure surfaces as a live error, as before this branch. `Failed` still means the append itself failed.
- **Why:** fsync failures are rare, but a slow or hung fsync kept the Composer locked and Ctrl-C could not exit. The base settled from memory with no wait.
- **Source:** Finish review round 1 (decided by the human)

## Finish review round 1, F2 (`live_session.rs` `begin_new_session`): the fix plan published the fresh Session before closing the old log

- **Answer:** Close (and sync) the old log, then publish the fresh Session, then deliver the `/clear` reply. The reply still follows the publish, which removes the race.
- **Why:** `new_session_during_a_save_keeps_the_old_sessions_last_turn_on_disk` pins that observing the fresh Session means the old log is synced; publishing first broke it.
- **Source:** Finish review round 1

## Finish review round 2, V1: a background log failure must reach an idle loop

- **Answer (human):** The reply still goes on enqueue. The log publishes the writer's failure on a Session-tagged watch, and the loop selects on it, reporting one live error. Approved as an explicit expansion of the F6 guarantee.
- **Why:** F6 says a later sync failure surfaces as a live error; waiting for the next append did not surface it on an idle Session.
- **Source:** Finish review round 2 (decided by the human)

## Finish review round 2, V4: a same-id retry after a child exits must get the original reply

- **Answer (human):** One shared request-reply index per child for its whole life; the coordinator keeps it through teardown and terminal and replays from it. Approved as new coordination state.
- **Why:** handing the index over at exit left the teardown window answering `Rejected` for a request the child had accepted.
- **Source:** Finish review round 2 (decided by the human)

## Finish review round 2, V7: new `Rejection` variants are a stored-value change

- **Answer:** No format marker. `design.md` and `plan.json` record that `Rejected` lines now carry values an older same-format build cannot read, and `log_tests` round-trips them.
- **Why:** `session-store-and-config.md` requires the round-trip for a serialised-type change; `log.rs:61` says to reconsider before the first breaking change to `SessionEvent` or `LogLine`.
- **Source:** Finish review round 2

## Finish review round 2, R1-R3/T1: reply identity is not yet scoped by (Session, log generation)

- **Answer (human):** Ship the reviewed fix on a draft PR and track the remaining lifecycle gaps as bugs, rather than keep chasing them in this run.
- **Why:** five review rounds each surfaced a new race in the same teardown/retry area; the indexes need a (Session, generation) redesign, which is a separate change.
- **Source:** Finish review round 2 (decided by the human)

## T15: design names the `request` params `command: Command`, but `Command` holds a `ReplySender` and has no serde

- **Answer:** `request` params are `{session_id, action: Action}`. The JSON-RPC id stands in for the Request Id and the reply sender, and `Shutdown` never crosses the wire. design.md:17 and :131 are stale; update them in the finish pass.
- **Why:** design.md:146 says the JSON-RPC id stands in for `ReplySender`. plan.json T1 defines `Action` as the serde target, and T14 consumes it.
- **Source:** Loop batch 1

## T15: design shows `detach` → `{}`, but results are externally tagged (`"Detached"`, `{"Reply":{..}}`)

- **Answer:** Keep the tagged results, so a response parses once at the edge without the pending-request table. The Client still keys pending calls by id, and a result whose type does not match the pending method is a protocol fault. Update design.md:130 in the finish pass.
- **Why:** The design already names results by type (design.md:128-129), and `Incoming::parse` is stateless (ADR-0003, parse once). Both ends run the same version except for `hello`.
- **Source:** Loop batch 1

## T15: the snapshot field `live` is untyped in the design

- **Answer:** `live: Vec<LiveChange>`, built by T20 from the Session's `LiveState` (Mode, root-only Config, Error, PreparationFailed). A child's `live` carries the error that `fail_child` set. Children travel in `children`, not as `ChildStarted`.
  - Right after the attach response, T20 sends each running tool's latest progress as `session/update Delta{ToolProgress}`.
  - T20 adds a test: attach during a running tool and the Client sees its progress.
- **Why:** `LiveState` has no serde (live.rs:46). Tool progress exists only as a `LiveDelta`, and a reattach mid-command would otherwise show nothing (US-1). Adding a progress `LiveChange` would change the agreed variant list.
- **Source:** Loop batch 1

## T15: catalogs, files and git payloads are `serde_json::Value` placeholders

- **Answer:** Keep the placeholders in T15. T30, T31 and T32 each:
  - replace theirs with a typed payload defined outside `src/ui`;
  - add `src/protocol/message.rs` and `tests.rs` to their files;
  - move the probe or discovery code they call out of `src/ui`.
  By the end of PR 4, `message.rs` has no `serde_json::Value`.
- **Why:** The current types (`GitSnapshot`, `FileReference`, `StartupSelectionMetadata`) live in `src/ui`, which the daemon cannot import (ADR-0008). Nothing reads the fields yet.
- **Source:** Loop batch 1

## T15: application errors share JSON-RPC code -32000, with the typed `ServerError` in `error.data`

- **Answer:** Keep one code. Pin the literal JSON of the `hello` request and of the `VersionMismatch` error response in a test, because that is the one exchange read across versions.
- **Why:** JSON-RPC reserves -32000 to -32099 for server errors, and the design names no numbers. Separate codes would duplicate the typed data.
- **Source:** Loop batch 1

## T26 (found while resolving T15): the Session's serde skips the runtime model and effort

- **Answer:** On the daemon build, T26 takes the root's model and effort from the stored settings, which the loop records at start and on every switch. No wire change.
- **Why:** types.rs:83-84 skip them and durable.rs:46 resets them to defaults. The UI reads the runtime model (ui/store/agent.rs:106).
- **Source:** Loop batch 1

## T17/T18: child feeds are not reachable from the registry (`RootSubagents` is loop-private, and its coordinator is swapped on `/new`)

- **Answer:** The root's `FeedHandle` carries the children map. `ChildFeeds` moves to `live_session/attach.rs`, and `FeedHandle::children()` hands it out. `SubagentCoordinator::new` takes the root's `ChildFeeds` (`start_with` keeps its signature for tests), and the loop passes `config.live.feed_handle().children()` in. The dead `RootSubagents::child_feeds` is deleted. No `LoopWiring` field, and no change to `host.rs` or `sessions.rs`.
- **Why:** T17 says the root hands out its children's feeds, and T20 owns only `server.rs`. A map keyed by child id needs no swap tracking. A `LoopWiring` field would push `agent_loop.rs` to the 1000-line limit.
- **Source:** Loop batch 1

## T18: `open{Continue}` duplicates the first half of `resolve_startup` to find the latest Session id

- **Answer:** Keep the duplication; add no `Startup::session()`. A comment on `SessionRegistry::latest` says the id is found before claiming, on purpose.
- **Why:** Resolving first would do context work that a Join wastes. It would also let a stale model be committed if the live root switched models and closed between the resolve and the claim. Claiming first, then resolving inside the Starting slot, rules that race out.
- **Source:** Loop batch 1

## T18/T19: `/clear` sent to a shared root resets it in place and detaches every Client (US-5a)

- **Answer:** In the daemon build, the T19 server intercepts `/clear` and does not forward it to the loop.
  - It classifies with the loop's own `resolve_submission`. On `Builtin::NewSession` it calls `Attached::start_new` and replies `Accepted{outcome: NewSession{session_id: Some(new_id)}}`.
  - On failure it replies `Failed{message}`.
  - `Outcome::NewSession` gains `session_id: Option<Uuid>`, which the in-process loop sends as `None`.
  - T20 stops forwarding the old root's feed to a connection whose seat moved. T26/T28 re-attach to `new_id`.
  - T19 adds a duplex test: `/clear` from one connection leaves the other on the running old root.
- **Why:** T9 makes `/clear` Agent-resolved (`command/submission.rs:72`), and design.md:153 has the reply carry the new root's `session_id`. There is no `/new` command, so the design's "/new" means `/clear`; that is a stale name to fix in the finish pass.
- **Source:** Loop batch 1

## T17: no task assigned a feed update carrying a Live Change, so `ChildStarted`/`ChildEnded` could not reach a follower

- **Answer:** Add `SessionUpdate::Live{after_seq, change}`. `SessionDraft::emit` records it among the draft's deltas, so a commit broadcasts it in order. It is never logged.
- **Why:** design.md lists `Live` among the `session/update` notifications. Without it, T17's child start and end exist only in memory.
- **Source:** Loop batch 1 review

## T17 review: a child finished `Ok` with no outcome became an error that ended the root loop in the default build

- **Answer:** Restore the base behaviour: log a warning and import nothing, with no `ChildEnded` and no error. A Finished-Err child ends with `ChildEnded{Failed}` only if it was announced. An error for a child never listed emits neither change, as `fail_child` ignores unknown ids, because `ChildStarted` needs the delegation, which the error path lacks.
- **Why:** plan.json preserved_behavior: the default build behaves as today. The case is unreachable, because `ChildRun::finish` and `launch` both settle an outcome.
- **Source:** Loop batch 1 review

## T16: per-Session reads move to the Client Environment in both builds

- **Answer:**
  - `ReadRoot::resolve(raw, &ClientEnv)` replaces `TryFrom<String>`. `~` expands from the Client's `HOME`, falling back to the process home.
  - A relative Launch Directory resolves against the Client's `PWD` before the process cwd.
  - In-process, the Client Environment is the process environment, so only a stale `PWD` differs from the base.
- **Why:** design.md Research, "Env read in the daemon": per-Session reads take the Session's `ClientEnv`, and the Host is shared by both builds.
- **Source:** Loop batch 1 review

## T20: `attach{since}` answered with lines alone missed Live Changes and children that came and went while the Client was away

- **Answer:** `attach` always answers with a Snapshot. `since` is accepted on the wire but unused.
- **Why:** Live Changes (Mode, Config, Error, PreparationFailed) are never logged, so lines cannot carry them. design.md allows a Snapshot or Events, and US-6 says a Client "attaches again for a snapshot". Always answering with a Snapshot deletes a code path.
- **Source:** Loop batch 2 review

## T20: follow recovery when a child cannot be read

- **Answer:**
  - A `ChildStarted` catch-up that can neither attach the child's feed nor read its log ends the follow with `Lagged`, so the Client re-attaches. An impossible attach start does the same, and is logged as an error. `Lagged` always names the root, even when a child's feed lagged, because the Client recovers by re-attaching the root.
  - At `attach`, a finished child whose log is unreadable is skipped with a warning, so the Session stays attachable.
  - A finished child with no log, a record from before the log, has seq 0. Any other read error skips the child.
- **Why:** `Lagged` is the Protocol's documented re-attach path. Skipping unreadable child logs with a warning is an existing Operational Rule (src/agent/CONTEXT.md) that `store.children()` follows.
- **Source:** Loop batch 2 review

## T20 review: a finished child's log is read twice per attach (Session, then last seq)

- **Answer:** Kept, and filed as a follow-up (miso-qk46.75). Reading it once needs a `session_store` API that returns the Session and its last seq together, for example `read_child_with_seq`. The daemon must not re-implement replay.
- **Why:** Information hiding: the log layout stays in `session_store`. The cost is one extra read per finished child per attach.
- **Source:** Loop batch 2 review

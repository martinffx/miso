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
- **Why:** design.md Research, "Env read in the daemon": per-Session reads take the Session's `ClientEnv`, and the Host is shared by both builds.
- **Amended:** (Amended in finish review round 2, R2-28, human decision: instruction discovery takes no Client Environment; a Launch Directory is always absolute.)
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

## P2 review A1: a follower of a root whose loop failed never saw `Closed`

- **Answer:** The Live Session's `Feed` owns the only strong broadcast Sender, and `FeedState`, shared by every Feed Handle, holds a weak one. When the Live Session drops, every follower's `recv` returns None and the Server sends `Closed`. Attaching to an ended feed returns the last written snapshot and an attachment that ends at once.
- **Why:** Once the Sender sat in the shared `FeedState`, a held seat (`LiveRoot.feed`) kept it open (design.md Notifications: `Closed` when the root stops). With ownership in the Live Session, the channel closes on every exit path, with no Drop step and no new state.
- **Source:** Finish review round 1

## P2 review B1 (human decision): the root's loop decides its own close

- **Answer:** A daemon root with no Client exits from its own loop when it is idle. The check runs after the loop has had its chance to start a call. The loop is idle when it has no provider call and no queued command, and `Session::is_executing()` is false. A running tool is executing; a start latch the loop could not act on holds nothing. A call parked on an approval or a question still lets the root close. The exit goes through a handshake under the registry lock that marks the slot `Closing`, so no Client seats on a closing root. The registry no longer predicts idleness from a Session it observes from another task. This amends T18's close mechanism. (Amended in finish review round 2, R2-4: a Wake no longer holds the root.)
- **Why:** Only the loop's private Wake knows that a child's result is still to be sent, and the Session cannot tell a fresh Pending result from one whose send failed. A rule evaluated from the Session elsewhere therefore left two windows where a Client-less root closed and lost a child's result: after the result was imported, and after a busy root's turn ended. Child loops already exit this way.
- **Source:** Finish review round 1, grill session

## P2 review B1 (human decision): only `Finished` settles a listed child

- **Answer:** The root's copy of a child in its children list stays unsettled until the `Finished` event imports the child's result in the same commit. A settled child Session that arrives first does not settle the copy.
- **Why:** The child publishes its settled Session before `Finished` arrives, so nothing showed work pending in between.
- **Source:** Finish review round 1, grill session

## P2 review B2: daemon `/clear` opened the fresh root in the Client's directory

- **Answer:** `Attached::start_new` opens the fresh root from the Live Session's Launch Directory, with the caller's Client Environment. `Attached` no longer keeps the Client's cwd.
- **Why:** per-session-context US-1: a new Session started from a resumed one takes the Live Session's origin, because its tools run there. The in-process `/clear` does the same.
- **Source:** Finish review round 1

## P2 review B3/B4 (human decision): new daemon roots read the current Saved Defaults

- **Answer:** A new root's model (when none is stored), effort, mode, tool limits, read roots and shell rules come from the Config Owner's current state, with Env Locks applied. They no longer come from the Config loaded at launch. The daemon's `/clear` uses the same values and does not carry over the old root's session-only `/model` or `/mode` choice. Making `/model` and `/theme` save to miso.toml is a separate tracker issue.
- **Why:** Saved Defaults are "used when a new session starts" (CONTEXT.md). Once the pickers save, `/clear` keeps the user's choice without any carry-over code.
- **Source:** Finish review round 1, grill session

## P2 review B13 (human decision): `/clear` from a root's only Client stops the old root's work

- **Answer:** `/clear` first seats the caller on a fresh root. Then, when the caller held the old root's only seat, it marks the old root `Closing` and shuts it down. If the fresh root cannot open, the caller stays on the old root and nothing changes. When another Client holds the old root, its work keeps running (US-5a).
- **Why:** The in-process `/clear` stops the old work (US-9). Old tools left running unattended in the same workspace would race the new Session.
- **Source:** Finish review round 1, grill session

## P2 review B10 (human decision): follow recovery reads a child's log only when it has no feed

- **Answer:** `catch_up` reads a child's log only when the child has no feed, which means it has finished. When a feed exists but attaching to it fails, the follow ends with `Lagged`. This amends T20's follow-recovery entry.
- **Why:** The log fallback treated a running child as finished, so its later updates were silently dropped and no `Lagged` was sent.
- **Source:** Finish review round 1, grill session

## P2 review B11 (human decision): the follow drain releases on the child's `Closed`

- **Answer:** `Held` stays and is released when a child's read returns `Closed`. The per-child `Notify`, `Read::Drained` and the held-open test are deleted.
- **Why:** With A1, a child's feed closes when its Live Session drops, so the ordering guarantee holds without the extra machinery.
- **Source:** Finish review round 1, grill session

## P2 review A17 (human decision): Live Delta times use serde's default `SystemTime` form

- **Answer:** The `rfc3339` module is deleted. Live Delta times use the same form as Snapshots and the Session Log. This amends plan T14.
- **Why:** One time reached a Client in two formats, and the log's format cannot change without a migration.
- **Source:** Finish review round 1, grill session

## P2 review B26 (human decision): a build id in `hello`, in P3

- **Answer:** `hello` will carry the version plus the git commit, with a dirty marker, set by a build.rs. It lands in P3 with the version restart, and design.md's "exact `CARGO_PKG_VERSION`" line is corrected then. It is a tracker issue; there is no P2 code. (Amended in P3 finish review round 1, human decision: a dirty build id is `<commit>-dirty.<secs>`, the build script's run time.)
- **Why:** Every build from source is version 0.1.0, so a rebuilt binary would talk to an older daemon and US-4's restart would never fire.
- **Source:** Finish review round 1, grill session

## P2 review B15 (human decision): a child's early Live Changes are not replayed on catch-up

- **Answer:** Accepted, with a `review-decision:` comment at `catch_up`.
- **Why:** Nothing reads a child's live state today, and a child's failure also arrives as `ChildEnded{Failed}`. Reconsider when the UI shows a child's mode or error.
- **Source:** Finish review round 1, grill session

## P2 review A21/B7: test-only visibility

- **Answer:** Only `live_session`, `context` and `read_roots` on `Root` stay `pub(crate)`, because production code reads them. The app tests observe the published Session, and the tool checks run in the Host's own test module. `SessionRegistry::live_roots` is kept, with a `review-decision:` comment, for T22's idle exit.
- **Why:** testing.md says never to assert on private fields. The registry is unwired in P2, and moving about 40 test sites to watching feeds would cost more than the risk it removes.
- **Source:** Finish review round 1

## P2 review: protocol rules written into design.md, and cleanups

- **Answer:**
  - API Design now records the call order and errors: `hello` first, one root per stream, `NotLive` on `request`, re-attach after `/clear`, and `files` and `git` answering `MethodNotFound` until T30-T32. It also records that a reply may arrive before its `Committed` lines, that `/clear` is deduplicated per stream only, and the JSON-RPC departures.
  - `ServerResult::Events` is deleted, and `since` is documented as accepted and unused (T20).
  - Glossary, plan.json file lists and test names are corrected.
- **Why:** SDD corrections, so the design matches the built server (B12, B14, B20, B25, B27-B33).
- **Source:** Finish review round 1

## P2 review: deferred to tracker issues

- **Answer:** Each of these becomes a tracker issue, with the P3 Client or socket work, or later:
  - A6: a feed snapshot misses a Live Change emitted during a held request.
  - A15, B18, B19: wire paths and env parsed at the seam.
  - A19: size check on `ToolResponse` content.
  - A20: `ShellRules` and the agent cap parsed at the seam.
  - B17: open-error messages carried on the wire. (Done in P3 finish review round 2, human decision.)
  - B23: a per-direction line limit.
  - B24: convert the pid before sending a signal.
- **Why:** Each is valid but latent until a real Client or socket exists.
- **Source:** Finish review round 1

## Finish review round 2, R2-3/R2-31 (`agent_loop.rs`, `root_close.rs`, `daemon/host.rs`, `types.rs`, `config/settings.rs`): the default build compiled the daemon root's close, though ADR-0015 says it ships no daemon code
- **Answer:** `root_close`, the `close` fields of `LoopWiring`, `LoopState` and `Root`, the loop's close check and seat wait, `Session::is_executing` and `ConfigState::effective_*` compile only with `daemon`. The seat wait is a cfg pair ahead of `tokio::select!`, whose branches take no `#[cfg]`; without the feature it never resolves. `is_executing` moves to the gated `types/executing.rs`, not `root_close.rs`, so it keeps the Session's private fields and its tests keep the types test helpers. `forward_and_wake` moves to `root_subagents.rs` to keep `agent_loop.rs` clear of the 1000-line limit.
- **Why:** ADR-0015 Rollout: without the feature Miso ships no daemon code. `types.rs` had also grown past the 500-line target with daemon-only logic.
- **Source:** Finish review round 2

## Finish review round 2, R2-4 (human decision; `root_close.rs` `RootClose::ready`): a woken child result kept a parked root with no Client live
- **Answer (human):** `ready` no longer counts the Wake. A root parked on an approval or a question whose background child finishes closes once nothing executes; the result is in the log and recovery delivers it on the next open. Amends B1.
- **Why:** a parked root cannot act on the Wake, so it never cleared and the root never closed (US-3). An unparked root still starts the delivery before its close check runs.
- **Source:** Finish review round 2 (decided by the human)

## Finish review round 2, R2-28 (human decision; `instructions.rs`): instruction discovery read a relative Launch Directory against the Client's `PWD`
- **Answer (human):** The `ClientEnv` parameter and the `PWD` branch are removed, with their test. Amends T16, design.md Research ("Env read in the daemon") and plan T16.
- **Why:** a Session's Launch Directory is always absolute, so the branch never ran.
- **Source:** Finish review round 2 (decided by the human)

## Finish review round 2, R2-10/R2-14 (`daemon/host.rs`): a new root's child limit came from the launch Config, not the Saved Defaults
- **Answer:** `start_root` takes `max_children` from `saved.max_concurrent_agents`. `Host` keeps neither the launch `Config` nor its shell rules; `app.rs` builds the in-process overview's Config rules from the launch config.
- **Why:** B3/B4: new roots read the current Saved Defaults. Config validation rejects 0, so at launch the two agree and the in-process build is unchanged.
- **Source:** Finish review round 2

## Finish review round 2, R2-5 (`live_session.rs` `start_stored`): a resumed root listed its stored children only once its loop ran
- **Answer:** Recovery lists each stored child in the draft `start_stored` commits; `prepare_activated_session` no longer lists them.
- **Why:** an `attach` before the loop's first step got a Snapshot without them, and the loop's listing was a live write no follower was sent.
- **Source:** Finish review round 2

## Finish review round 2, R2-36 (`daemon/server.rs` `detach`): design.md says every call but `hello` needs `hello` first, but `detach` answered without it
- **Answer:** `detach` before `hello` gets `InvalidRequest`; design.md:135 is unchanged. `files` and `git` keep their documented `MethodNotFound` until T30-T32.
- **Why:** the call order is a recorded protocol rule; aligning the one call that broke it keeps the rule whole.
- **Source:** Finish review round 2

## Finish review round 2, R2-32 (decisions.md B13, `sessions.rs` `Attached::start_new`): B13 said the old root closes before the caller is seated on the fresh one, but the code seats first
- **Answer:** The code's order stands and B13's text is corrected. A `/clear` whose fresh root cannot open leaves the caller on the old root, untouched; a registry test pins it.
- **Why:** closing first would leave the Client with no root when the fresh one fails to open.
- **Source:** Finish review round 2

## Finish review round 2: protocol, plan and glossary text corrected to the built server
- **Answer:** On `Closed` the Client opens the Session again with `open{Resume{id}}`, then attaches. plan T18 states B1's close and its files; T17 hands out child feeds through `FeedHandle::children()`; T22 modifies `src/daemon.rs`. CONTEXT.md states the Session Registry rule with the root as subject and defines Snapshot and Session Update.
- **Why:** SDD corrections (R2-12, R2-21, R2-22, R2-23, R2-26). Attaching again to a stopped root answers its last Snapshot and `Closed` at once.
- **Source:** Finish review round 2

## Finish review round 2: kept, commented or deferred
- **Answer:**
  - H2 (human): `MAX_IN_FLIGHT` stays a per-stream bound, with a comment; its test goes with B23.
  - H3 (human): A19 stays deferred.
  - H4 (human): a child joined mid-turn shows its first turn once it commits, with a comment.
  - `review-decision:` comments for R2-1, R2-16, R2-24, R2-25 and R2-30.
  - Tracker issues for R2-9 with R2-29, and for R2-33; R2-20 joins B23.
  - R2-18 is not applied: deleting the per-type unknown-variant tests would drop tests plan T14 lists; the human decides.
- **Why:** each is latent or test-only in P2, with no reachable defect, or would cost more churn than it removes.
- **Source:** Finish review round 2 (H2-H4 decided by the human)

## T21: plan puts the runtime-dir resolver in `src/config.rs`; it lives in `src/fs_private.rs`

- **Answer:** `runtime_dir()` sits beside the Instance Lock and private-file helpers in `fs_private.rs`; `config.rs` gains no runtime-dir code; its `log_path_from` reads the shared `state_dir_from`. Empty or relative `XDG_*` values are ignored, per the XDG spec.
- **Why:** only the Daemon and Client read it; `config.rs` is 894 lines and has no daemon use. The `XDG_STATE_HOME` fallback is one function, `fs_private::state_dir_from`, which `config::log_path_from` also uses (finish simplify pass).
- **Source:** Loop batch 1

## T25: design says the Client reconnects with `hello` then `attach`; the server needs `open` first

- **Answer:** A reconnect sends `hello`, then `open{Resume{root}}`, then `attach`, then retries pending `request` calls with their ids. design.md US-6 and Errors and plan.json T25 now say so.
- **Why:** `daemon/server.rs` answers `attach` with `NotLive` on a connection that has not opened its root, and an earlier entry here says "On Closed the Client opens the Session again with `open{Resume{id}}`, then attaches".
- **Source:** Loop batch 1

## T24: a first-connect version restart re-greets before SIGKILL

- **Answer:** After SIGTERM and the 5 s wait, the Client greets whatever answers: a Daemon of its own Build Id is left alone; another pid of another build is an error (`StillMismatched`); the same pid, or no answer, gets SIGKILL. A connection closed before the `hello` answer on a first connect counts as not running and is retried within the start patience.
- **Why:** two Clients upgrading at once (US-2 with US-4) would otherwise SIGKILL a stale pid while a healthy new Daemon holds the lock; a Client in the accept backlog at idle exit would otherwise fail hard.
- **Source:** Loop batch 1 review

## T22: the Instance Lock is taken before credentials and the Host

- **Answer:** `miso daemon` takes the Instance Lock before loading auth or building the Host; a signal stop flushes the log and exits holding the lock; idle exit releases it after removing the socket. The Daemon is detached with `setsid` (design.md), not a process group.
- **Why:** concurrent starts (US-2) must not both refresh credentials; a Daemon left on the Client's controlling terminal could take SIGHUP, which is a stop, when the terminal closes (US-1).
- **Source:** Loop batch 1 review

## T22 `daemon/sessions.rs` `live_roots`: its `review-decision:` said "called only by tests until the daemon process wires the registry"

- **Answer:** Reworded to say the Daemon's idle exit and the registry tests read it. The decision itself (keep `live_roots`) stands; only the stale fact changed.
- **Why:** T22's idle exit now calls it (`daemon/process.rs`), which is the case the comment anticipated.
- **Source:** Loop batch 1 review

## T26: design says the Client folds committed lines with `Session::update`; `update` validates every line

- **Answer:** The remote Agent Store folds each committed line with `fold` and validates once per batch with `validate_folded`; `update` stays test-only. Live Changes use the shared `Session::apply_live`, now compiled for the `daemon` feature too.
- **Why:** the Agent validates once per decider result, so a multi-event batch can be invalid between its lines; per-line `update` would fail on valid input and force spurious re-attaches. `fold` and `validate_folded` are the two halves of `update`, so the model stays shared.
- **Source:** Loop batch 2

## T26: restorations reach the right Client without a Reply change

- **Answer:** The remote store offers only the Pending Restorations it is entitled to: those its own Cancel reply names (`Restored{turn_ids}`), those added just before a `PreparationFailed` Live Change tagged with its own submission id (a rejected file reference), and those pending in its first Snapshot (crash recovery, first to acknowledge). It hides the rest when it pins the root; the restoration step is unchanged.
- **Why:** the reply and the committed lines can arrive in either order, and changing `Reply` would cross an agreed contract. A request's refusal over the wire (an error response) maps to `Rejected{UnknownSession}`, since `Failed` would clear the draft.
- **Source:** Loop batch 2
- (Reopened in P3 finish review round 2, human decision: a rejection decided inside the submission's request reached followers before its lines; the submission's request now finishes before preparation, so every rejection's lines precede its PreparationFailed.)

## T26/T28: `/clear` re-attach and the end reason are handled in the Client

- **Answer:** `Accepted{NewSession{Some(new)}}` switches the store's root and attaches to `new` (T26). When the store ends on `Upgraded` or `Lost`, the reason is printed to stderr after the terminal is restored (T28).
- **Why:** decisions T18/T19 leave the re-attach to T26/T28; with an empty draft the UI quits on a gone Agent and the message would otherwise never be seen.
- **Source:** Loop batch 2

## T28: the daemon build starts without catalogs until T32

- **Answer:** On the daemon build the Client builds the banner and pickers from its own config and modes, an empty Skill Catalog and the default Agent Catalog; the workspace root comes from `Opened.origin`. T32 (P4) replaces this with catalogs from `open`.
- **Why:** `Opened.catalogs` is still a placeholder in the P2 protocol, and T32 owns startup catalogs.
- **Source:** Loop batch 2

## T29: "version restart recovers a cut-off turn as Interrupted" end to end needs a fake model the binary cannot reach

- **Answer:** No production code is added (no endpoint override, no test provider, no second binary). `tests/daemon.rs` covers the restart end to end: a Daemon of another Build Id is refused at `hello` with its pid; a Daemon SIGTERMed mid-turn is replaced, and `open{Resume}` recovers the Session and makes a fresh provider call. The Interrupted branch of the same recovery is covered by `src/agent/live_session/tests/resume_interruption.rs` (from a real on-disk log), and the Client's stop-and-restart by `src/client/hello/tests.rs`. Every spawned Daemon gets `HTTPS_PROXY`/`ALL_PROXY` pointing at a local proxy that never answers, with a cleared environment and the fake key `sk-test`, so provider calls stay local. plan.json T29's test text is corrected.
- **Why:** custom endpoints were removed on purpose (`src/config.rs:485`), so an override would reopen that decision. ADR-0015 gives every stop one recovery path (`LiveSession::start` → `recover_startup_session`), so the end-to-end restart plus the Live Session's Interrupted tests compose. Reaching Interrupted end to end would need a fake Responses stream that emits a function call and then hangs. Residual risk: if the provider client ever calls `.no_proxy()`, one request with `sk-test` would leave the machine and the test would fail loudly.
- **Source:** Loop batch 3 (Resolver)

## Finish review round 1: P3 Client, daemon process and Build Id

- **Answer:** F1 (human): a reconnect never starts a Daemon. It dials without a launcher (`Client::dial`, which also replaces `greet_without_starting`'s launcher); no Daemon listening ends with `Lost("the daemon stopped; run miso again")`, any other dial error with its own message, and backoff remains only for a listening Daemon that drops the handshake. design.md US-6, Architecture 4, Errors and Trade-offs and plan T25 say so. F5 (human): a dirty Build Id is `<commit>-dirty.<secs>`, the build script's run time (amends B26); `build.rs` runs `git --no-optional-locks status`. Blocking Conventions: the Agent Store's transport is one private `Transport` enum; the lock test is driven through `connect_greeted`; the `detach` test and the `ClientApp` field reads are recorded with `review-decision:` comments. Fixed: `NotStarted` names miso.log and `main` flushes the log before returning; dropping a Client closes its socket; the detached Daemon runs from `/`; a refused reopen names the problem; one `CALL_PATIENCE`; `MisoUi::new` removed; glossary names (`instance_lock`, `daemon_build`); docs for `/clear` retries, ADR-0015, the re-greet rule, terminology and T21. Restorations first seen in a later Snapshot stay hidden (accepted, `review-decision:` at `Remote::new`, Known limitation). F6 (owner check) and F42 (over-limit Snapshot, joins B23) left by the human; other non-blocking findings filed as tracker issues.
- **Why:** F1, F5, F6 and F42 were decided by the human. Blocking Conventions findings are fixed or recorded, never deferred; non-blocking ones are fixed only when local and cheap. With only the first connect starting a Daemon, a silent startup failure and a leaked Client per failed reconnect matter more. Deleting or weakening tests is out of bounds.
- **Source:** Finish review round 1 (Resolver; F1, F5, F6 and F42 decided by the human)

## Finish review round 2: P3 restorations, open errors and auth

- **Answer:** Human decisions: (G1) the submission's request finishes before its file references are prepared, so a rejection decided at once reaches followers after the lines that restore the text, also on a fresh Session (reopens T26); (G4) `NotFound`, `Corrupt` and `Io` carry the open error's message, so the Client prints the cause (closes B17); (G9) on the daemon build `miso auth` and logout refuse while a daemon is listening. Everything else from round 2 is left: "we do not yak shave, we ship" — non-blocking findings become tracker issues, including two small regressions from round 1 (`git add` mints a new dirty Build Id; HOME unset with the daemon running from `/`). G2 and G3 were honored (round-1 review-decision comments).
- **Why:** G1 was the only blocking finding; G4 and G9 lose user data or mislead on the daemon build's main path. The human declined the rest.
- **Source:** Finish review round 2 (human decisions)

## Finish review round 3: P3 auth probe and test seams

- **Answer:** The `miso auth` refusal probes the Daemon's Instance Lock instead of connecting, because a connection counts as a Client and restarts the Idle Grace; the message says the daemon exits 5 minutes after the last miso quits. The refusal is tested end to end against a real daemon; the G1 ordering test goes through `LoopHarness`; a duplicate remote-store test is deleted; the one-batch request test pins a single-line request batch.
- **Why:** Round-3 review of the round-2 fixes: the connect probe defeated its own advice, and three tests sat below their seam or duplicated one.
- **Source:** Finish review round 3 (in bounds)

## P5 scope: explicit upgrades (human, grill session)

- **Answer:** Land P1–P4 as designed, then P5 removes the implicit-upgrade machinery. (1) The protocol is additive-only: unknown fields ignored, unknown variants logged and ignored, an unknown request answered `method not found`, a breaking change is a new method. (2) No version matching: `hello` exchanges versions for information; the TUI shows a notice suggesting `/restart`. (3) The version is `CARGO_PKG_VERSION+<commit>`: no dirty marker, build time or `git_files`. (4) `/restart` is the explicit upgrade: `Shutdown`, then connect as on startup and resume. (5) A dropped connection is reconnected once, with no backoff or request retry.
- **Why:** The exact-match rule (US-4) and safe retry (US-6) produced most of P3's code and review findings, including a regression where `git add` restarted the shared daemon. Explicit upgrades and an additive protocol need neither. ADR-0015 already says upgrades get no special handling.
- **Supersedes:** US-4, the US-6 retry rules, the T24 mismatch rules, round-1 F1 and F5, and B26's amendment. Review leftovers miso-qk46.97–.125 and .80, .81, .84–.87 are closed as won't-fix.
- **Source:** Human decision (grill session after the P3 finish review)

## P5 scope amended: tolerant reader and a minimum supported version (human)

- **Answer:** "Additive-only" is replaced by a tolerant reader: add or remove fields, variants and methods; never change an existing message's meaning or shape. Each release carries `MIN_SUPPORTED`; `hello` exchanges `{version, min_supported}`. A daemon older than the TUI's minimum: the TUI offers only `/restart`. A TUI older than the daemon's minimum: it exits and asks to update miso. Otherwise the soft notice.
- **Why:** Features will be dropped eventually; a minimum supported version makes removals explicit without bringing back implicit restarts.
- **Source:** Human decision during P5.

## T33: unknown data variants raise the minimum supported version (human)

- **Answer:** Keep serde's externally tagged enums and the strict (`deny_unknown_fields`) tool-input types. A new variant inside Session data, or a change to a strict type, raises `MIN_SUPPORTED` instead of adding custom deserializers.
- **Why:** serde cannot skip an unknown variant that carries data; an older TUI would drop the whole update. The minimum supported version already makes such changes explicit.
- **Source:** Human decision during P5 (T33 report).

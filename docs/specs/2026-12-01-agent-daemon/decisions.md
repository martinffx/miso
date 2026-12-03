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

# Unattended Decisions: Session View removal

Decisions taken during the `/spec-loop` run in place of the human. Each records the
contradiction, the answer adopted, and why it stays inside the approved design and plan.

## D1 — Keep the test Follower separate from ChildFollower (P1 review F7)

- **Contradiction:** the P1 review suggested moving the private `ChildFollower`
  (src/agent/subagents.rs) beside `Replica` and reusing it as T4's test Follower.
- **Adopted:** keep them separate, as `plan.json` T4 prescribes. The test Follower is
  test-only harness code; the production follower stays private to subagents.
- **Why in bounds:** follows the approved plan; filed as miso-qk46.8.19 for a later look.

## D2 — T4: `SubagentCoordinator::start_with` takes the root's `ChildFeeds` (approved by the human)

- **Contradiction:** T4's harness must observe children on their own Feeds, but the
  cfg(test) `start_with` built its coordinator with no `ChildFeeds`, so children never
  registered on the root's Feed.
- **Adopted:** `start_with` gains a `feeds: ChildFeeds` parameter passed to `spawn`;
  `spawn_root` wires `feed.children()`; other callers pass `ChildFeeds::default()`. No new
  test-only symbol.
- **Why in bounds:** chosen by the human during the run.

## D3 — T4: tests read runtime settings as a Client sees them

- **Contradiction:** several tests asserted `settings().model` / `reasoning_effort` on the
  View; the Feed does not carry runtime settings.
- **Adopted:** assert on the saved settings (`saved(s)`) and a `shown_model` helper that
  mirrors `Remote::with_stored_settings`; model switches on a turnless root await the
  request's `Reply::Accepted`. The gap where SetModel on a turnless root never reaches
  Clients is filed as miso-qk46.8.25 (human chose "file it, verify later").
- **Why in bounds:** no production change; assertions move to the edge the design names.

## D4 — T5b: assertions on state the Feed does not carry; the /new re-attach race

- **Contradiction:** some moved integration asserts read state the Feed never carries
  (runtime settings, live tool progress pruning, the open accumulation turn), and a
  multi_thread `/new` test exposed a pre-existing race: `begin_new_session` closes followers
  before the fresh Session is published, so a re-attach can snapshot the old Session.
- **Adopted (recommended):** settings and live-only asserts read the loop's final Session
  (`agent_task` returns it); the accumulation-turn reads take a fresh Snapshot attach
  (`attached_now`). The test Follower re-attaches briefly while waiting (`look_again`) and the
  production race is filed as bug miso-qk46.8.26, not fixed here.
- **Why in bounds:** no production change; every assert keeps its meaning at an edge a Client
  or the loop's owner sees. Fixing the race changes Feed behaviour outside this plan.

## D5 — P2 review: the failed-write test exposes a Feed divergence; file it, don't fix it here

- **Contradiction:** design.md says "a real bug [a migrated test] exposes is fixed in the same
  change". Migrating `the_first_failed_write_is_published_once_and_the_change_is_kept` onto a
  Follower shows that after a failed log write the Feed sends no further lines, so a Client's
  Replica silently diverges from the writer.
- **Adopted (recommended by review verification):** the test keeps "the change is kept" on the
  writer and pins on a Follower only what the Feed carries (the error, once). The divergence is
  filed as bug miso-qk46.8.28. The obvious fix (close followers on a failed append) is unsafe —
  for a child a closed Feed means the child ended — so it needs its own design.
- **Why in bounds:** P2 is test-only; the bug is pre-existing on main, reachable only after a
  disk write failure, and the human asked to take the recommended option for blockers.

## D6 — T8: delete the test-only in-process helpers T8 leaves dead, rather than allow dead code

- **Contradiction:** once T8 moves every UI test onto the Remote fixture, the cfg(test)
  `AgentStore::with_sink` / `attach_view` (src/ui/store/agent.rs) and the fixture's
  `command_channel`, `Source::Channel` and `LiveFixture.view` have no users, so
  `clippy -D warnings` fails. The plan leaves their deletion to T9.
- **Adopted (recommended):** T8 deletes those test-only items now instead of adding
  `#[allow(dead_code)]`; T9 still deletes the production transport (`Transport::InProcess`,
  `AgentStore::new`, `AgentCommandSink`) and the remaining in-process test that exercises it.
- **Why in bounds:** pure deletion of code T9 already deletes; no behaviour change; avoids
  lint suppressions.

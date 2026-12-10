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

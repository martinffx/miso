# Unattended Decisions

Contradictions the unattended run settled without asking. Each stays within the approved design.

## T1: the ACP SDK makes every JSON object in Miso keep insertion order

`agent-client-protocol` and its schema crate require `serde_json` with `preserve_order` and `raw_value`, and Cargo turns these on for the whole binary. Keys used to be sorted, and `serde_json::Value` is now larger.

- **Answer:** Keep the pinned SDK. Sort the keys of a skill call's stored arguments, whose text is sent to the Provider. Box the approval in `ToolGate` and the message in `Signal::Gate`, which Clippy now finds too large. Accept the new order everywhere else: tool schemas, the skill list and tool outputs change once and then stay the same on every run, so the first call after upgrading misses the prompt cache. When arguments break several schema rules, a different one may be reported first.
- **Why:** Neither crate can be built without the features, and every SDK release since 0.15.0 has them. No `HashMap` is turned into JSON, so nothing varies between runs. Existing logs keep their stored bytes. `mixed_skill_preparation_preserves_order_and_repeated_invocations` failed until the skill arguments were sorted. Boxing follows the shell sandbox decision for `ShellApproval.justification`.
- **Source:** Loop batch 1

## T3: v4 records must be listed, but store no Launch Directory

The plan lists unimported v4 and v5 records with their Launch Directory. A v4 record stores no origin.

- **Answer:** A list for one directory gives that Project's v4 records the asker's origin, as `--continue` and resume already do. A list of every Project leaves v4 records out with a warning. Zed's thread import asks without a directory, so it will not show a v4 Session until that Session has been opened once from its directory.
- **Why:** The per-Session context spec gives a v4 record the current launch origin. Without a directory there is none to give, and a guess would become permanent when the Session is first opened and imported. Making the field optional would change the agreed call.
- **Source:** Loop batch 1

## T3: one refused file hid the rest of its Project

`session_files` fails on the first symlink, which is right for `--continue` but would have hidden every other Session of that Project from a list.

- **Answer:** A list skips the refused file with a warning and goes on. `latest()` and `children()` still fail on it. `latest()` and the list share the probing of one root log.
- **Why:** The design skips an unreadable log, not its Project. Symlinks are still never followed (ADR-0002).
- **Source:** Loop batch 1

## T7: ACP ids are Miso item ids, but two items do not expose theirs

The plan's file list for T7 has no Agent file, and `ResponseItem` and `ReasoningItem` keep their id private to `agent::types`.

- **Answer:** Add a public `id()` to both in `src/agent/types/assistant_turn.rs`, as `ToolItem` already has.
- **Why:** The design makes Miso's item ids the ACP ids, so that live updates and replays agree. Reading the id back through serde would copy every text.
- **Source:** Loop batch 2 (settled by the driver: a missing path in the plan, no design choice)

## T10: matching a prompt by its text has no caller until T19

T10 says that after a fresh Snapshot an unmatched prompt is matched by its item text. A thread attaches only once, before any prompt, until T19 (PR 2) adds attaching again.

- **Answer:** Build and test that rule in T19, where a fresh Snapshot can arrive during a prompt. T10 matches by `request_id` only.
- **Why:** T19 already owns `src/acp/prompt.rs`. The repository's anti-patterns forbid handling a state that cannot occur yet, and none of T10's listed tests covers it.
- **Source:** Loop batch 2 (settled by the driver)

## T9-T15: the Session-following code gets its own file

The plan puts the Replicas in `src/acp/thread.rs`, which reached 475 lines in T9, with four more tasks adding to it.

- **Answer:** `Replicas` moves to `src/acp/replicas.rs`. It is pure, so the split follows the design's line between IO and pure units.
- **Why:** ADR-0003 aims for under 500 lines a file.
- **Source:** Loop batch 2 (settled by the driver)

## T10: two small Agent changes the plan does not list

Matching a user item to its prompt needs the turn and item a log line writes, and the rule for which Subagent results are delivered without new input was written out in two places already.

- **Answer:** Add `TurnHeader::user_items()`, and name the rule once as `RunOutcome::delivers_without_prompt()`, used by the loop, the Session and `acp::prompt`. Behaviour does not change.
- **Why:** If the copies drifted, a prompt would hang or end early. Found by the batch 2 review.
- **Source:** Loop batch 2

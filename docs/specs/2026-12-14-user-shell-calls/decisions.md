# Unattended Decisions

Decisions spec-loop took in the human's place. Review each in the PR.

## T3: design decision 8 names a "prose fallback" that does not exist

- **Answer:** A Recorded turn projects only through the native synthetic call/output path, which is the inline user Tool Item loop in `prompt_turns_with_limits`. No prose fallback was added.
- **Why:** `docs/specs/2026-07-22-file-reference-projections/design.md:629` says "there is no prose fallback", and neither `src/agent/projection.rs` nor `src/provider/responses_client.rs` has one. Inventing one would add scope beyond the design's intent.
- **Source:** Loop batch 1

## T5: Live Output for a User Shell Call needs `src/ui/views/tool_progress.rs`, which plan.json does not list

- **Answer:** T5 also owns `src/ui/views/tool_progress.rs`. `tool_progress_output` now iterates User Turn tool items as well: Running items whose kind is Shell. The signature and the Assistant path are unchanged. A test through `StreamSection::sync` asserts that the Live Output appears.
- **Why:** `tool_progress_output` read only Assistant items (`src/ui/views/tool_progress.rs:18-21`), and the production map comes from it (`src/ui/views/stream_section.rs:144`), so decision 13's Live Output never reached the screen. No listed file can fix this without duplicating the chunk decoding.
- **Source:** Loop batch 1

## Finish review round 1, R1: Composer History encoded the draft kind as a leading `!`

- **Answer:** History entries and the browsing stash now carry `(DraftKind, String)`, and `DraftKind::encode/decode` are gone. Design decision 9 and the Composer History glossary entry now say an entry keeps its kind. Recall still reopens a Shell Draft with `cmd`.
- **Why:** A prompt that starts with `!` (from Home+`!`, closing a Shell Draft that holds `!x`, or restoring `!important`) was recalled as a Shell Draft. Enter would then run it as an ungated User Shell Call (`src/ui/store/composer.rs` decode). Composer History is in memory for one run, so no stored contract changes.
- **Source:** Finish review round 1

## Finish review round 1, R2 and R5: "settled" was keyed on the Recorded status, which a later call moves on

- **Answer:** The new `UserTurn::holds_settled_user_shell_call` is derived from content. The stable prefix in `commit.rs` and the Current Run skip in `current_run.rs` use it in place of `status == Recorded`.
- **Why:** The next fresh call moves a Recorded turn to Submitting and then Done. A resize or Verbosity toggle while it was Submitting duplicated it in scrollback. Once it reached Done, it restarted the Current Run at the shell command's start time.
- **Source:** Finish review round 1

## Finish review round 1, R3: a Recorded turn after an open Assistant Turn was committed

- **Answer:** `draft_turn` now closes the stable prefix at the end of any Streaming or AwaitingToolResponse Assistant Turn. This replaces the narrower empty-Response check.
- **Why:** A `!cmd` run mid-turn can settle while the continuation is still to come. The continuation then grew the Assistant Turn above lines already committed, which lost reply lines and duplicated the shell turn. Before User Shell Calls, nothing stable could follow an open Assistant Turn, so the rule changes nothing else.
- **Source:** Finish review round 1

## Finish review round 1, R4: tests repeated at a higher level (testing.md:13)

- **Answer:** Deleted the UiHarness tests for Enter-on-empty, Backspace-closes and no-picker, the `submit.rs` loop test, and the duplicate Recorded-commit Stream Section test. The behaviour stays covered at component, store and projection level.
- **Why:** The rule says "Test a step, a component or a store at its own level, not here."
- **Source:** Finish review round 1

## A finished `!cmd` calls the model, and shows the standard shell card

- **Answer:** A User Shell Call that runs to its end (`Completed` or `Failed`) opens the start latch, so an idle `!cmd` starts a Provider call carrying the command and its output. A cancelled or interrupted one starts none. The shell turn renders as the standard shell card (`shell(cmd)`), with no `> !cmd` line.
- **Why:** The human tried the feature and wants `!cmd` sent to the model as the prompt when nothing else is pending. This reverses design decisions 1 and 14 ("never starts a Provider call itself"). Rendering both a prompt line and a `shell(cmd)` card showed the command twice.
- **Source:** user feedback on PR #116

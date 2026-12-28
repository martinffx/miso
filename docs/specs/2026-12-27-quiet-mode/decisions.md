# Unattended Decisions

## T1 — Scrollback tests still call the original level Quiet

- **Answer** — Rename the local variable and assertion message in `crates/ui/app/src/realm/stream_section.rs`. Keep the assertions intact.
- **Why** — The design renames the old level at every use. The plan omitted this test file from T1.
- **Source** — `feat/verbose-quite`, batch 1.

## T1 — Scrollback bypassed the level selector

- **Answer** — Use the selector for both live commits and exit output in `stream_section.rs`. This extends the earlier test-only change.
- **Why** — The store can hold Quiet after Verbose. Reading the raw field at lines 62 and 81 would bypass the Normal fallback.
- **Source** — `feat/verbose-quite`, batch 1.

## T1 — Two more tests refer to the former default

- **Answer** — Rename the local in `fullscreen/exit_flush.rs` and correct the comment in `scrollback_resize.rs` now. T8 still owns the integration coverage.
- **Why** — Both references describe Normal. Changing them with the other renames keeps the tests consistent.
- **Source** — `feat/verbose-quite`, batch 1.

## T5 and T6 — Tool progress also constructs TranscriptProps

- **Answer** — Supply no thinking clock in T5 and an empty set of opened items in T6 in the `tool_progress.rs` test fixture.
- **Why** — The fixture renders Verbose output. Both new fields are required for construction and neither should change the expected output.
- **Source** — `feat/verbose-quite`, batch 2.

## T5 — Verify the child clock at the View

- **Answer** — Add a test to `crates/ui/views/src/transcript/tests.rs` that advances time while a Subagent shell runs.
- **Why** — Component tests supply their own clock. Only the View chooses which clock the child receives.
- **Source** — `feat/verbose-quite`, batch 2.

## T7 — A full cycle can happen between frames

- **Answer** — Check for level changes on Transcript events as well as draw and exit. Document when opening detail holds a view at the bottom.
- **Why** — The Runtime batches input. Three Ctrl+O presses before a draw return to the original level and can leave both panes open.
- **Source** — `feat/verbose-quite`, batch 2 review.

## Review — Documentation search blocked by screening

- **Answer** — Discard the interrupted review and restart from the full branch diff. Trace changed symbols and callers with screened commands.
- **Why** — The scanner stopped a broad documentation search. The interrupted review cannot provide evidence for publication.
- **Source** — `feat/verbose-quite`, review restart.

## Review — Apply the evidence plan to every role

- **Answer** — Restart the entire review. Every role uses the screened full diff for changed prose and checks claims against source, tests and the glossary.
- **Why** — The second review stopped during independent documentation discovery. Neither interrupted round counts toward publication.
- **Source** — `feat/verbose-quite`, second review restart.

## T7 — Resize during a click

- **Answer** — Cancel the pending click when the viewport changes. Preserve any active selection.
- **Why** — A different header can occupy the same cell after a resize.
- **Source** — `feat/verbose-quite`, review of `91db33ba`.

## T6 — Keep layout targets and coverage together

- **Answer** — Carry `BlockItems` through layout and derive the target and covered cards from it.
- **Why** — Two separate options allowed a call to claim group coverage.
- **Source** — `feat/verbose-quite`, review of `91db33ba`.

## T3 — Verify launch precedence at the Client boundary

- **Answer** — Keep the four metadata cases and side-effect checks. Verify the first frame separately in the UI harness.
- **Why** — The binary opens a real terminal and cannot use the UI crate’s private harness. A headless Client would let one test cover both.
- **Source** — `feat/verbose-quite`, review of `91db33ba`.

## T1 and T3 — Exercise startup and remapping through frames

- **Answer** — Assert the visible count, header and output in the startup and Find tests.
- **Why** — Frames verify what the user sees without reaching into the Runtime’s private store.
- **Source** — `feat/verbose-quite`, review of `91db33ba`.

## T5 — Verify actual layout reuse

- **Answer** — Retain the existing test-only layout identity checks alongside frame assertions.
- **Why** — Matching text can hide a rebuild. The public output does not report whether each turn reused its layout.
- **Source** — `feat/verbose-quite`, review of `91db33ba`.

## T2 — Saved defaults in a file with invalid verbosity

- **Answer** — Use the same string-only parser for startup and saved defaults, with Normal as the editor’s fallback.
- **Why** — An unrelated edit to an already-invalid file could show a table as a valid level.
- **Source** — `feat/verbose-quite`, follow-up pass.

## T1 and T8 — Describe available detail

- **Answer** — Qualify Quiet in key help and describe optional times, counts and click targets in the guide.
- **Why** — Scrollback skips Quiet, and some cards have no hidden content.
- **Source** — `feat/verbose-quite`, follow-up pass.

## T6 — Answered questions are separate from grouping

- **Answer** — Let users open question headers with hidden detail in Normal and Quiet. Preserve the group boundary.
- **Why** — A completed question ends a Work Group but remains a tool call with an answer.
- **Source** — `feat/verbose-quite`, follow-up pass.

## T6 — Keep ownership on the last repeated call

- **Answer** — Leave the last call as the owner. Appending a matching call can fold an open run.
- **Why** — The design chooses the last card. Keeping the run open as it grows requires a different ownership rule.
- **Source** — `feat/verbose-quite`, follow-up pass.

## T4 — Keep the shared projection

- **Answer** — Leave body construction before grouping in place.
- **Why** — No measurement showed a regression that would justify another projection path for closed groups.
- **Source** — `feat/verbose-quite`, follow-up pass.

## T6 — Recompute repeats after filtering empty thoughts

- **Answer** — Keep the second pass when silent thoughts are removed.
- **Why** — Calls separated by a silent thought become adjacent. The test for opened groups verifies that they fold as in Normal.
- **Source** — `feat/verbose-quite`, follow-up pass.

## US-3 and US-4 — Return to the starting level and open sections independently

This revision supersedes the Ctrl+O cycle and shared group click target in
[US-3 and US-4](design.md#us-3-must-ctrlo), including T6's repeat folding in open Quiet groups.

- **Answer** — Ctrl+O pairs Quiet with Normal for a Quiet start in Fullscreen Mode. Every other start pairs Normal with Verbose. Each Transcript remembers opened detail per level.
- **Answer** — In Quiet, replace the clicked summary in place. Show just the thoughts or replace the count and failure lines with one header per call, including repeats. Each header toggles its own detail. The `−` at the left of the first expanded row closes only that section. Normal keeps its folded runs.
- **Why** — A user who clicks `13 tools called` expects 13 calls and wants to read thoughts separately. A second Ctrl+O should restore the view they left.
- **Source** — User feedback on draft PR #188.

## US-4 — Keep the header visible

This supersedes the summary replacement and first-row `−` in the previous decision.

- **Answer** — Keep each Quiet section's header above its indented content. A click anywhere on a `▸` header opens it and a click on the same `▾` header closes it. Show these arrows on tool headers with detail in Quiet and Normal too.
- **Answer** — Miso remembers which calls were open when the user folded the tool list. Show failures separately only when the list is closed.
- **Why** — Readers expect to close a section where they opened it. The first call needs its own click target.
- **Source** — User feedback on draft PR #188.

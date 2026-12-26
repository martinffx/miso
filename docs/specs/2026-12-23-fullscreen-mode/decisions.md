# Decisions

Corrections approved by the human before the run started, then Unattended Decisions made during it.

## Before the run

- **PRs:** six stacked draft PRs, one per phase, each reviewed until clean.
- **ADR number:** ADR-0024, because open PR #147 also adds an ADR-0023.
- **Storybook:** the mock in `design/storybook/` changes with the UI it mirrors, in the same commit.
- **Commits:** T3-T5, T7-T8, T11-T13 and T15-T16 are one commit each, as `plan.json` says.
- **Codex:** the port stays pinned to `af74524125`. Later upstream changes to the ported files serve features the design leaves out.
- **Libraries:** `arboard` 3.7 without its image support and with `wayland-data-control` is the only new library. `unicode-segmentation`, already in `Cargo.lock`, becomes a direct dependency. tuirealm and ratatui stay.

# Unattended Decisions

## T1: the streaming row count does not agree with the wrap, as the plan assumes

- **Answer:** fix it in its own commit before T1, in `src/ui/views/projection/commit.rs`, which T1's file list leaves out. T1 stays a pure refactor, and its agreement test covers every width from 0 to 80.
- **Why:** `wrapped_answer_prefix_line_count` counts with a one-cell gutter, but answers are drawn with a two-cell one (`⏺ `). At a fixed width this only delays a commit. A resize while an answer streams can lose or repeat text in scrollback. `design.md`, Scope, allows bug fixes in Scrollback Mode, and the drawn rows do not change.
- **Source:** Loop batch 1

## `wrapping_and_margins.rs`: a test this run added duplicates a broader one

- **Answer:** delete `streaming_response_stable_count_counts_the_two_cell_answer_gutter`, after checking that `a_streaming_answer_commits_the_rows_its_complete_lines_wrap_to` fails with the old one-cell gutter.
- **Why:** the kept test checks the same count at every width from 0 to 80, and two resize tests cover the visible bug. The deleted test was never on `main` and no acceptance criterion names it.
- **Source:** Finish review round 1, PR 1

## `logical.rs`: two gutter fields must have the same width, and only a comment says so

- **Answer:** `Content::Text` carries one `gutter` and `shows_gutter`. Rows that do not show the gutter are indented by as many blank cells.
- **Why:** ADR-0003, decision 2. The wrap measured one field and the streaming row count the other, so a mismatch would bring back the row-count bug. `design.md` still describes what is drawn: the continuation prefix is now derived from the first.
- **Source:** Finish review round 1, PR 1

## PR 1 follow-up pass: minor findings left as they are

- **`terminal.rs`, an import only `inspection_tests.rs` uses:** left. T2 requires that file unmodified, and it gets `Paragraph` through `use super::*`.
- **`render.rs`, paragraph lines joined and split again:** left. `main` does the same, the cost is unmeasured, and it stays inside one function.
- **`tests/logical_lines.rs`, the snapshot's fallback tag omits modifiers:** left. Only the name badge reaches it, and the badge sets none.
- **`theme.answer_text`, which nothing reads:** left to miso-gmjf, which covers both removing it and using it.
- **Source:** Finish follow-up pass, PR 1

## `design.md`: Position ownership and two delivery rows disagreed with `plan.json`

- **Answer:** `design.md` now says that the UI Store's transcript slice owns the Position, and lists T3-T5 and T11-T13 as one commit each.
- **Why:** `plan.json` T5 puts the Position there, as ADR-0014's store-or-local rule asks now that a new Session and a change of Viewed Agent reset it; the Composer first reads it in T8. "Before the run" already sets the commits. PR 2 is built from this text.
- **Source:** Finish follow-up pass, PR 1

## T3-T5: some of the text layout has no caller until selection

- **Answer:** `TextLayout::text`, `next_grapheme` and `previous_grapheme` wait for the tasks that first call them: `text` in T12, the grapheme steps in T12 or T14. Their assertions move with them, so T12 must assert the exact text of T3's range test. T3 keeps the four tests its plan entry lists, asserting on offsets.
- **Why:** T3 says its commit needs no `dead_code` allowance. A `#[cfg(test)]` or an `expect` would keep code that only tests use.
- **Source:** Loop batch 2

## T4: helpers that only tests call

- **Answer:** `render_blocks_to_lines`, `RenderedBlocks` and `final_lines` move into the test files; `wrapped` in `commit.rs` now wraps the blocks, where `design.md` names `render_blocks_to_lines`. `TranscriptLayout::layouts()` stays, as `#[cfg(test)]`.
- **Why:** production takes logical lines now. A correct cache shows only in which allocations it returns, as `RenderedSession` and `InspectorView` already prove theirs.
- **Source:** Loop batch 2

## T5: ADR-0014 names the Inspector's scroll as component-local

- **Answer:** T5 also notes in ADR-0014 that the scroll position moved to the UI Store, under the same rule (miso-keds).
- **Why:** the ADR would otherwise describe state that no longer exists.
- **Source:** Finish review round 3, PR 1

## T5: names still say Inspector, a word the glossary now avoids

- **Answer:** `Base::Inspector` becomes `Base::Subagent`; the layout's `InspectorFooter`, `InspectorAreas`, `inspector_footer` and `inspector_areas`, and `view_inspector`, take `subagent` the same way. Comments, `docs/usage.md` and the Storybook mock follow, including files T5's list leaves out. Tests change only where they name one of these. Test names, helpers, files and test comments that say "inspector" stay; new tests use the glossary's terms.
- **Why:** `AGENTS.md` forbids `_Avoid_` words in type and function names, and Subagent is already the glossary's term. Stable test names show that no test was dropped. `Base::Transcript` would mislead, because the root draws the Transcript too from T8.
- **Source:** Loop batch 2

## T5: a decision comment in `follow.rs` names the deleted `InspectorView`

- **Answer:** the comment now names the Transcript in both places. Its decision, rationale and reconsider condition are unchanged. The run's rules let only reviews write `review-decision:` comments, so this edit is an exception to check in the PR.
- **Why:** the Transcript reads the same `live().error()` of the same listed child.
- **Source:** Loop batch 2

## T3: a row's source was found by searching for its text, which can panic

- **Answer:** `wrap_words` and `wrap_logical_line` report each row's source range, and `Row` carries it in place of the text. A range ends at the first space dropped inside its row; what follows has no width and lies between that row and the next, so a range over both still holds it. This changes `views/text.rs`, `logical.rs`, `render.rs` and the prompts' `wrap.rs`, which T3's list leaves out or marks as reuse. Drawn rows do not change. A grapheme with no width has no cell, so no cell names it: T14 must keep its cursor as an offset, not a cell.
- **Why:** a zero-width word after a full row joins that row without the space before it, so the row's text is not in the source. Changing the wrap instead would change scrollback, or hide the character from approval prompts, which show it as an escape.
- **Source:** Finish review round 1, PR 2

## T4: an anchor counts characters, where the plan says a byte offset

- **Answer:** an Anchor names a line of its block and a character of that line. Offsets inside `TextLayout` stay in bytes. `plan.json` T4 now says so, and T12 says how a selection keeps its ends.
- **Why:** a running thought's line starts with a pulse of three bytes or one, always one character, so a row held while the pulse was blank moved up whenever the dot showed. `design.md` names no unit, and the type is private to the views.
- **Source:** Finish review round 1, PR 2

## PR 2 follow-up pass: minor findings left as they are

- **`src/ui/CONTEXT.md`, the rule for following again names only PgDn and a sent message:** left to T8, which rewrites it for the Esc and follow control stories. It must say that a held view follows again whenever it reaches the end, a larger window included.
- **`transcript/text.rs` and `cache.rs`, cell columns and `clock_secs` that production does not use yet:** left. T8 passes the clock for the root, and T12 and T13 use the columns. Remove either if its task lands without it.
- **`transcript/cache.rs`, the error row has its own cache:** left. Without it an unrelated publish lays the row out again, and T4's test that it lays nothing out would have to stop checking that row.
- **`components/transcript.rs`, `reached_end` could hold `Latest`:** left. The draw never puts it there, and it would change nothing. T8 reworks this struct for the root and can narrow the type then.
- **`transcript/text.rs`, `TextLayout::new` takes a `Vec` it only reads:** left. Its one production caller drops the lines, so borrowing saves no copy and changes ten call sites.
- **Source:** Finish follow-up pass, PR 2

## T8: its files and description left out what the root Transcript needs

- **Answer:** T8 may also change `transcript/cache.rs`, `position.rs` and `tests.rs`, and ADR-0014, and its description says that the root passes the clock for a running shell's timer.
- **Why:** the banner becomes the first entry, and entries are built and placed in those files. Scrollback Mode shows the timer, so Fullscreen Mode must too. ADR-0014 can name the Composer as the Position's reader once T8 makes it one (miso-uroc).
- **Source:** Loop batch 3

## T7-T10: what the plan left open

- **Answer:**
  - The banner is built once at launch, as in Scrollback Mode: `/reload` and a theme change do not alter it.
  - "New activity" means that the turns or a running tool's output changed since the view was held. After a reconnect or `/reload` it can show although nothing is new.
  - On a very short terminal the Composer, a prompt and the follow control keep their rows first, and the Transcript gets what is left.
  - The wheel moves three rows. It works under a prompt or a locked Composer, but not under a Modal or the permissions panel.
  - The exit summary is plain text, without colour.
- **Why:** each is what Miso already does elsewhere, or the simplest choice that meets the stories. A false "New activity" costs one look, and avoiding it would need a deep comparison.
- **Source:** Loop batch 3

## `exit_summary.rs`: the approved label "Continue" is a word the glossary avoids here

- **Answer:** the label stays "Continue", with a `review-decision:` comment, and the PR asks the human whether it should be "Resume".
- **Why:** `design.md`, story 8, gives the line word for word, and changing text the human approved is not the run's to do. `CONTEXT.md` calls opening a Session by its id Resume, and Scrollback Mode's hint says so.
- **Source:** Finish review round 1, PR 3

## `terminal.rs`: the display mode and the saved root viewport could disagree

- **Answer:** `RealmTerminal` holds one private `Surface` (`Inline`, `Inspection { root }` or `Fullscreen`) in place of its `DisplayMode` and `root_viewport`. `DisplayMode` is still what a launch and `restore_terminal_modes` take. This rewrites `set_inspection`, which Scrollback Mode uses, with the same writes in the same order.
- **Why:** ADR-0003, decision 2: Fullscreen Mode never has a saved root viewport, but the two fields allowed it. Scrollback Mode is frozen in what it does, and `inspection_tests.rs` passes unmodified.
- **Source:** Finish review round 1, PR 3

## `terminal.rs`: a resize asks for the cursor, and an unanswered query ends the UI

- **Answer:** the whole-screen branch of `draw_with_height` no longer calls `clear` after `resize`. Scrollback Mode's Subagent view shares it, so on a resize it no longer sends a second clear and a cursor move. The drawn rows do not change.
- **Why:** ratatui's `resize` already clears and forces a full repaint. `clear` first waits up to two seconds for the cursor's position, and an error there ends the run loop. `design.md`, Scope, allows bug fixes in Scrollback Mode, and `inspection_tests.rs` passes unmodified. T7's "Scrollback Mode bytes are unchanged" holds apart from this.
- **Source:** Finish follow-up pass, PR 3

## T6: the fullscreen row said "Applies on restart", which `/restart` does not do

- **Answer:** the row, `docs/usage.md` and the Storybook mock say "Applies the next time miso starts". The other rows keep their text. T17's row says that it applies at quit.
- **Why:** `/restart` restarts only the Daemon and `/reload` keeps the launch mode, so a user who followed the old text saw no change. The meaning in `design.md`, Settings, is the same: the mode never changes mid-run.
- **Source:** Finish follow-up pass, PR 3

## PR 3 follow-up pass: minor findings left as they are

- **`run/tests/fullscreen.rs`, Transcript behaviour tested through `UiHarness`:** left. `plan.json` asks for harness coverage, and moving passing tests gains nothing.
- **`terminal/fullscreen_tests.rs`, `quit_alone_releases_the_mouse` overlaps the quit-then-drop test:** left. One shows that quitting does the work, the other that `Drop` adds nothing.
- **`run.rs`, no test for the Scrollback Mode guard on leaving a lost Subagent:** left. A test would pin the behaviour that miso-6s35 asks the human to decide.
- **Source:** Finish follow-up pass, PR 3

## T12: a selection cannot reach the entries it needs, in files the plan marks as reuse

- **Answer:**
  - The snapshot pins the `TranscriptProps`, and while a selection exists the pane's own cache lays those out. `cache.rs` only derives `Clone` on them. `position.rs` shows its entries to its siblings and gains `hold`, a scroll that never follows. T14 to T16 may add to `position.rs` and `selection.rs` what they first call.
  - A view that follows is held once something is selected, not on a press. The wheel scrolls the pinned text and keeps the selection.
  - A drag selects between the left edges of two cells, and the view's last column means the row's end. A double or triple click past a row's end selects nothing.
  - Entries are joined by the line breaks drawn between them. Line breaks at either end of a selection are not copied, and only selected characters are highlighted. Codex copies such a break and highlights a cell for it.
- **Why:** `TranscriptLayout`'s entries are private, and `rows()` gives only drawn lines. Pinned props give the same allocations back from the Memo, so a selection lays out nothing, and a resize lays the Session out once instead of twice. A Delegated Result can fill its row, so its last character could not be reached by a drag. `design.md`, story 3, leaves out only gutter, padding and soft wraps.
- **Source:** Loop batch 4

## T11-T13: what the plan left open

- **Answer:**
  - A local copy that fails says so; it does not fall back to OSC 52, as Codex does. Over SSH or in tmux, "Copied" means that the clipboard of the machine Miso runs on took the text, whatever the terminal did.
  - One copy runs at a time: a second one fails at once and says why. GNU screen, WSL, HTML and the primary selection are left out.
  - A copy result shows in the Mode Line for three seconds. If Miso quits first, the system's clipboard still gets the text, but a pending OSC 52 is not written.
  - A prompt keeps a mouse selection; a Modal, the permissions panel or a prompt that fills the frame ends it. A click elsewhere leaves it.
  - Clicks count together within 400 ms on the same cell, as in Codex. Edge scrolling moves one row a frame.
  - Miso does not ask the terminal for focus reports, so a drag that loses the window ends with the next press or key.
- **Why:** each is the smaller choice that meets the stories, or what Codex does.
- **Source:** Loop batch 4

## T14: what the plan left open

- **Answer:**
  - The cursor starts at the start of the lowest visible row with text. Home and End follow the whole line, not the wrapped row, and a page is the view less one row. Enter without a mark leaves and copies nothing. All of these are Codex's rules.
  - Esc leaves at once, even with a mark, as `design.md` says; Codex clears the mark first.
  - The follow control or a press in the Transcript ends select mode, the wheel does not. Keys it does not use are dropped, not typed into the draft.
  - `transcript.select` during a mouse selection starts afresh.
- **Why:** `design.md` names the keys but not these cases.
- **Source:** Loop batch 4

## T12: the snapshot module repeated what the selection holds

- **Answer:** There is no `snapshot` module. The Selection holds the pinned `TranscriptProps`, which are the snapshot. `design.md` and `plan.json` still name the module.
- **Why:** The props were kept twice and had to agree (ADR-0003, decision 2). Without the second copy the module only wrapped one field.
- **Source:** Finish review round 1, PR 4

## T14: `leader = "ctrl+space"` stopped Miso at startup

- **Answer:** `transcript.select` alone loses its default key when the leader is that key (any other default there is still an error), and `docs/usage.md` says so. T16 must do the same for `transcript.find`.
- **Why:** `design.md` promises that no config stops working.
- **Source:** Finish review round 1, PR 4

## T14: `composer.cancel` on a key select mode uses did two things

- **Answer:** Select mode's own keys come first. Any other key bound to `composer.cancel` still interrupts.
- **Why:** `design.md`: Esc acts on the first that applies.
- **Source:** Finish review round 1, PR 4

## T11: "Copied" over SSH may mean only the remote machine

- **Answer:** Unchanged, and `docs/usage.md` says what it means. A fourth result, or no fallback when tmux refuses, changes approved behaviour: the PR asks.
- **Why:** `design.md` names three results and Codex's rule. "Failed" would be wrong with `ssh -X` and in a local tmux.
- **Source:** Finish review round 1, PR 4

## PR 4 follow-up pass: a correction, and findings left as they are

- **T11-T13, "If Miso quits first, the system's clipboard still gets the text":** on Linux only if a clipboard manager runs. `docs/usage.md` says so.
- **`views/transcript/selection.rs`, `highlighted` walks a long line once per visible row:** left. It passes a frame only for a single line of tens of kilobytes, and the highlight is right.
- **`clipboard/tests.rs`, the quit bound scales with `HANDOVER_WAIT`:** left. The 250 ms is one named constant.
- **`projection/render.rs`, a row can split a joined emoji:** left. It is older than this work, Scrollback Mode draws the same rows, and the copied text is right.
- **`mode_line.stories.tsx`, select mode's hint is drawn by its story:** left. The README says so.
- **Source:** Finish follow-up pass, PR 4

## T15-T16: what the plan left open about find

- **Answer:**
  - The first match is the newest, and the search runs from there to the oldest, as in Codex. Moving past either end wraps, once all is searched; Codex does not wrap, the plan asks for it.
  - One frame searches at most 16 KiB of new text, as in Codex. Until all is searched the count is marked `…`. A query over 4 KiB matches nothing.
  - The view is held as soon as there is a current match, so output does not carry it away. Enter keeps it held and Esc puts back the earlier place.
  - PgUp, PgDn and the wheel scroll while finding, and Ctrl+O works. F3 again does nothing, nor does it in select mode; Ctrl+Space does nothing in find.
  - The query is one line: line breaks in a paste become spaces, where Codex keeps them.
  - A press in the text closes find where it stands. A prompt or a Modal keeps it.
  - `transcript.find` loses its default key when the leader is F3, like `transcript.select`.
- **Why:** Codex's rule wherever it has one that fits; otherwise the least that meets `design.md`, story 5.
- **Source:** Loop batch 5

## T15: Ctrl+N and Ctrl+P could step over matches not found yet

- **Answer:** A step, wrapping included, goes only through text already searched; until then the key does nothing. "Once all is searched" in T15-T16 now means the text that way. A query over 1 KiB matches nothing, not 4 KiB.
- **Why:** An entry is searched from its start, so the last match found so far may not be its last. With a 4 KiB query, streamed text took the whole step and the wait would never end.
- **Source:** Finish review round 1, PR 5

## T15: find counted text that the view cuts off

- **Answer:** A match that starts past the right edge is not found. Only an entry with a cut row is searched again at another width. Copying still takes the whole row.
- **Why:** `design.md`, story 5: "the text as drawn". At 80 columns a match late in a long shell command was counted with nothing lit.
- **Source:** Finish review round 1, PR 5

## PR 5 follow-up pass: findings left as they are

- **Enter always closes find,** also before a match is found, as `design.md`, story 5, says; Codex keeps an unmatched query open.
- **More tool detail or another width can take the current match out of view:** left. A held view keeps its top row (story 2); the next Ctrl+N or Ctrl+P brings the match back.
- **A running thought's pulse puts that entry's highlights out for one frame:** left. Avoiding it means searching in the draw.
- **A running command's three-line tail can move the current match by a few rows:** left. The text it named is gone.
- **Source:** Finish follow-up pass, PR 5

## Decided by the human, 2026-12-26

- **Enter in find always stays at the match** (stories 2 and 5): also on the last page with nothing newer, with `↓ Back to bottom` shown at once. Esc, a click on it, scrolling to the end or sending a message follows again. This replaces "Enter keeps it held" in T15-T16, which the last page broke.
- **The exit summary says "Resume"** (story 8), the glossary's word for opening a Session by its id.
- **The Agent List drops a Subagent the root no longer lists** (miso-6s35), in both modes: in Scrollback Mode it counts as a bug fix.
- **A crash in Fullscreen Mode is printed in the shell once the terminal is restored, and logged** (miso-gew9). Phase 6 does it.
- **No fourth copy result.** The three stay as they are, over SSH and in tmux too: the gain is too small for the code. `docs/usage.md` says what they mean.
- **Source:** the human, before PR 5

## T17: what the plan left open about the exit flush

- **Answer:**
  - It prints every row of main's transcript as the view would, the launch banner first. Rows the view cuts at its right edge print whole.
  - A Session with no turns prints nothing, as for the summary.
  - Colours only when stdout is a terminal. A failed write is logged and ignored, for the summary too.
  - Why the connection was lost now prints between the transcript and the summary, so that a long transcript does not carry it away.
- **Why:** `design.md`, stories 7 and 8, and the least that keeps the output readable.
- **Source:** Loop batch 6

## A crash in Fullscreen Mode: what the human's decision left open

- **Answer:**
  - A panic that ends the UI gives the shell back first, then prints the report and logs it. The last line is `Error: the UI stopped on a panic`.
  - A panic elsewhere draws nothing: it is logged, and its report prints after a normal quit. A forced exit leaves it to the log.
  - Only Fullscreen Mode installs the hook, so Scrollback Mode, the Daemon and `miso acp` print what they did.
- **Why:** the least that loses no report and draws nothing over the screen.
- **Source:** miso-gew9, before PR 6

## PR 6 review: findings left as they are

- **No test runs the wiring of the exit flush and the crash hook in `ClientApp::run`:** left. It needs the real binary on a terminal, which the repo has no harness for. The review ran both that way by hand.
- **A panic does not clear the status shown in herdr:** left. It was so before.
- **After a crash of the UI the log is closed, so a later panic is only printed:** left. It needs two panics in one crash.
- **A blank line now separates the printed transcript from the summary.**
- **Source:** Finish review round 1, PR 6

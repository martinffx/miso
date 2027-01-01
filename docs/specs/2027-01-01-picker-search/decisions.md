# Decisions

What changed from the approved design and plan, and why.

## T2, T4: `/plan` is now a built-in, so US-2 and US-6 disagree on its first row

- **Answer:** The exact name is first: `/plan`, then `/spec-plan`, with no description-only rows. Original criterion: `/plan` puts `/spec-plan` first.
- **Why:** `main` gained the built-in `/plan <task>` after the spec was written. US-6 puts an exact name first.
- **Source:** decided by the user before the run started.

## T8, T9: a space after `/plan` closes the picker on `main`, but the plan had it edit the query

- **Answer:** A space after or over `/plan` accepts it and records a Pick, as for a Skill. Other built-ins follow the plan, and Tab treats `/plan` as a built-in. The picker example `/plan spec` becomes `/loop spec`, which finds `/spec-loop`. `a_space_after_plan_over_another_previewed_row_writes_plan_and_closes` is replaced, because a space now accepts the previewed row.
- **Why:** `/plan` takes a task, which must be sent with one Enter (`read_command_edit` in `crates/ui/views/src/picker/composer_picker.rs`).
- **Source:** decided by the user before the run started; the Tab and test details follow from it and were in the approved run plan.

## Review round 1: the secret screen stopped a reviewer, so the round was thrown away

- **Answer:** None of that round's findings are used. A new full round runs, and `docs/usage.md` is read only in line ranges that pass the screen.
- **Why:** The review rules void a round when the screen blocks any read. The diagnostic was `stdout:1150: credential assignment`, on `docs/usage.md` at the merge base. That line is an example on `main` whose whole value is a quoted environment-variable placeholder, and this branch does not touch it. The branch's diff, each commit's patch and the commit log pass the screen. The same turn had also run a few listing commands outside the screen, and the coordinator had skipped the Triage and Scout steps.
- **Source:** Resolver, in bounds: review rounds have no cap, and nothing bypassed the screen.

## Review round 2: the secret screen stopped a second reviewer, so reviewers now read a filtered copy

- **Answer:** Round 2 is void too, and a full new round runs. Its reviewers read a copy of HEAD and the merge base kept outside the repository. In that copy, every line the screen's own rules block is replaced by a marker (79 lines in 36 files at each revision). Every command still goes through the unchanged screen. After that round closes, claims from the voided rounds that it did not raise are checked again from scratch. This replaces "None of that round's findings are used" for that step only.
- **Why:** The list of lines to avoid named 13 of the 79, and a broad search can hit any of them. The withheld lines are placeholders, test fixtures and type names already on `main`. This branch changes none of them.
- **Source:** Resolver, in bounds: the screen still runs on everything, and no gate is skipped.

## T2: ranking 10,000 paths can take longer than 8 ms

- **Answer:** Accepted, with no code change. The check holds for an empty query and for every single word tried (at most 6.9 ms). It is missed when two or three words each match most of the files: `crates src` takes 9.9 ms and `crates src rs` 14.3 ms.
- **Why:** These are medians in a release build, over this repository's paths repeated up to 10,000. Its real 1,351 paths take under 2 ms. The scan limit counts folders too, so a real list is shorter. Most of the time is the matcher's own scoring, and a cheaper score would change the order of the rows. An earlier figure of 6.1 ms is replaced by these.
- **Source:** Resolver, in bounds: the user allowed changes to the contract if they are logged.

## T2, T10: names stored with separate accent marks

- **Answer:** `ranking.rs` now prepares a non-ASCII name for the matcher itself. Such a name is found when its accent is in the query, so Tab no longer fills in a query that lists nothing. A letter after the accent no longer counts as the start of a word. Typing a composed `é` for such a name still finds nothing; typing `e` does.
- **Why:** The matcher took these names for plain ASCII and then refused any query with an accent. Matching both spellings needs a new dependency, which the design rules out.
- **Source:** Resolver, in bounds: US-1, and "The list narrows and stays open" in the Tab section.

## T7: marking long non-ASCII names, without a new dependency

- **Answer:** Each letter is now checked against the cluster before it, not against the whole name. The suggested direct dependency on `unicode-segmentation` is not added.
- **Why:** Listing 50 names of 100 Chinese letters took 8.8 ms, and 33 ms at 200 letters. It now takes 0.3 and 0.6 ms.
- **Source:** Resolver, in bounds: "No new dependency" still holds.

## T6: Picks are dated by the frame's time

- **Answer:** Both pickers take the time from the UI Store, not from the system clock. Tests set it there.
- **Why:** `docs/ui-architecture.md` allows clock reads only through the injected clocks.
- **Source:** Resolver, in bounds: a project rule.

## Claims from the voided rounds, checked again

- **Answer:** All 15 were checked against the code. One is fixed above. Seven go into the pass for small findings. Seven are left as they are: three were wrong or describe behaviour the design asks for, and four are true but not worth a change. In particular, Ctrl+U, Ctrl+W and Delete do nothing while `@` is open, so the "Any other edit" rule never sees a deletion.
- **Why:** The entry for review round 2 promised this check.
- **Source:** Resolver, in bounds.

## Follow-up pass: two behaviours that were wrong

- **Answer:** In `@`, an Enter refused by the input limit now puts back what was typed, as Esc does. Before, the draft could keep an earlier row's preview, and the next Enter would send that file. In `/`, a Skill name typed in full and a space now shows its argument hint, as Enter on the row does.
- **Why:** The design does not say what a refused Enter leaves, and the user never accepted the file it left. `docs/usage.md` and `crates/ui/CONTEXT.md` say the hint shows while a Skill has no arguments. The missing hint is older than this branch.
- **Source:** Resolver, in bounds: follow-up pass.

## Follow-up pass: Enter leaves two spaces before text that starts with one

- **Answer:** Left as it is, in both pickers. A space leaves one, as the design asks.
- **Why:** `main` does the same, a test there pins it for `@`, and the design says Enter "does what it does now". The cursor lands between the two spaces.
- **Source:** Resolver, in bounds: follow-up pass.

## Follow-up pass: the Mode Line says "shift+tab to cycle" while a Composer Picker is open

- **Answer:** Left, and filed as `miso-igj2`.
- **Why:** It was already wrong on `main`, where Shift+Tab did nothing in these pickers. The fix gives the Mode Line the picker's state, which is outside this feature.
- **Source:** Resolver, in bounds: follow-up pass.

## Follow-up pass: small findings left as they are

- **Answer:** No change for these. Restored text that begins like the draft up to the `@` reads as typing. A Skill's argument hint is not searched, and `^ $ ! '` are literal in `@`. Enter on a built-in is a Pick even if its submission then fails. `ranking.rs`, `composer.rs` and `tests/file_preview.rs` stay over 500 lines. `log_path` keeps its own lookup of the state directory. The test that draws a highlighted list twice stays.
- **Why:** The first has a `shortcut:` comment that says when to revisit it. The design asks for the next three. The files are under the 1,000 limit, and length alone is no reason to split one. The log path tests call `log_path_from` directly. The project's testing checklist asks each draw for a "draw twice gives the same buffer" check.
- **Source:** Resolver, in bounds: follow-up pass.

## Follow-up pass: names that start with `/` in a Modal

- **Answer:** `name_rank` keeps dropping a leading `/`, and a test now covers it. The pass had removed that step.
- **Why:** The Resolver took it for unused, but `/agents` lists descriptions the model writes, and one can start with `/`. Removing the step changed the order of that list.
- **Source:** Review round 5, which overrides the follow-up pass.

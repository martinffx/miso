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

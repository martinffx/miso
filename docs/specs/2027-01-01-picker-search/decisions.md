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

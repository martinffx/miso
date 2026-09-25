# Issue tracking

Use **beads** (`bd`) for all task tracking in this repository. Run `bd prime`
at the start of a session for current workflow instructions.

For spec-backed work, `plan.json` defines task details, dependencies, and validation.
Beads records execution status. Reuse existing issues linked to the plan; do not
create duplicate tasks or maintain separate Markdown task lists.

## Workflow

1. Run `bd ready` and `bd show <id>` to inspect available work. Follow the plan's
   dependency order when selecting a task.
2. Run `bd update <id> --claim` before starting work.
3. Record findings, blockers, and handoff context with `bd update <id> --notes`.
4. Run the task's required validation, then close completed work with
   `bd close <id>`.
5. Create issues with `bd create` for follow-up work that has no existing issue.

Use `bd remember` for persistent project knowledge rather than `MEMORY.md`.
Follow the session completion instructions in [AGENTS.md](../../AGENTS.md),
including `bd dolt push` and committing and pushing repository changes.

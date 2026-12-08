# Workflow and release

Authority: `AGENTS.md` (build, session close, practices), `docs/agents/issue-tracker.md`, ADR-0006 (release).

## Tracking with bd

All task tracking is `bd`; no TODO lists or `TaskCreate` (`AGENTS.md`). Loop: `bd ready`, `bd show <id>`, `bd update <id> --claim`, record findings with `bd update <id> --notes`, run the task's validation, then `bd close <id>`. Create an issue for follow-up work that has no existing one. Use `bd remember` for durable knowledge, not `MEMORY.md`. Run `bd prime` for the full command reference.

## Spec-driven flow

Substantial work lives in `docs/specs/<date>-<slug>/`: `design.md` (requirements and design) and `plan.json` (phases, tasks with `depends_on`, `inputs`, `files`, `validation.acceptance`). Beads records execution status; `plan.json` owns task detail. Do not duplicate tasks in Markdown. Skills drive the stages: `spec-brainstorm` writes `design.md`, `spec-plan` writes `plan.json`, `spec-implement` or `spec-loop` executes it, `spec-finish` validates and opens the PR. Example: `docs/specs/2026-10-22-ui-components/`. Small bounded work needs no spec.

## Quality gates

`make lint` (fmt check, clippy `-D warnings`, `--all-targets`, in the default daemon build and with `--no-default-features`), `make test` (`cargo test --locked`, then `--no-default-features --lib` for the in-process build), `make fmt`. CI (`.github/workflows/rust.yml`) runs `make lint` and `make test` on pull requests. Run both once before finishing a batch, a commit you will push, or a PR; while iterating, run focused tests.

## Commits

Conventional Commits with a scope, for example `feat(ui): ...`, `refactor(agent)!: ...`, `docs(ui): ...`, `build(release): ...` (see `git log`). Use `!` or a `BREAKING CHANGE:` footer for any breaking change to config, the session format or CLI flags: release-plz derives the version and `CHANGELOG.md` from them, so a missed `!` ships a breaking change as a patch (ADR-0006). The `code-commit` skill validates the message.

## Rebasing

When the base moved (for example, an earlier PR on the branch merged), rebase onto `main` and `git push --force-with-lease`. After resolving conflicts, run `git range-diff` and re-check every branch-touched file that `main` deleted or moved, so no test or change from `main` is dropped.

## Session close (from AGENTS.md)

1. File issues for remaining work.
2. Run quality gates if code changed.
3. Close finished issues, update in-progress ones.
4. `git pull --rebase`, `bd dolt push`, `git push`, then `git status` must show up to date with origin.
5. Clean up stashes and branches, verify, hand off. Work is not done until `git push` succeeds.

## Release pipeline (ADR-0006)

- Versioning is plain `0.x`: a breaking change bumps the minor, everything else the patch. No pre-release tags.
- release-plz (`.github/workflows/release-plz.yml`, `release-plz.toml`) opens a release PR with the version bump and `CHANGELOG.md` on each push to `main`; merging it pushes the `vX.Y.Z` tag. It does not publish or create the GitHub Release. It authenticates with the `RELEASE_PLZ_TOKEN` secret, because tags pushed with `GITHUB_TOKEN` start no workflows.
- cargo-dist (`.github/workflows/release.yml`, `dist-workspace.toml`) builds on the tag for `aarch64`/`x86_64` macOS and Linux musl, creates the GitHub Release and the shell installer.
- Distribution is GitHub Releases and `cargo install --git`; there is no crates.io publish. Older session files are not migrated.
- You do not hand-edit versions or the changelog; get the commit type right and let the release PR do it.

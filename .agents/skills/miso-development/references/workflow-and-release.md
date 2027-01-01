# Workflow and release

Authority: `AGENTS.md` (build, session close, practices), `docs/agents/issue-tracker.md`, ADR-0006 (release).

## Tracking with bd

All task tracking is `bd`; no TODO lists or `TaskCreate` (`AGENTS.md`). Loop: `bd ready`, `bd show <id>`, `bd update <id> --claim`, record findings with `bd update <id> --notes`, run the task's validation, then `bd close <id>`. Create an issue for follow-up work that has no existing one. Use `bd remember` for durable knowledge, not `MEMORY.md`. Run `bd prime` for the full command reference.

## Spec-driven flow

Substantial work lives in `docs/specs/<date>-<slug>/`: `design.md` (requirements and design) and `plan.json` (phases, tasks with `depends_on`, `inputs`, `files`, `validation.acceptance`). Beads records execution status; `plan.json` owns task detail. Do not duplicate tasks in Markdown. Skills drive the stages: `spec-brainstorm` writes `design.md`, `spec-plan` writes `plan.json`, `spec-implement` or `spec-loop` executes it, `spec-finish` validates and opens the PR. Example: `docs/specs/2026-10-22-ui-components/`. Small bounded work needs no spec.

## Quality gates

`make lint` (fmt check, file sizes, a plain `cargo check --workspace`, clippy `-D warnings` with `--all-targets`), `make test` (`cargo test --locked --workspace` in CI), `make fmt`. CI (`.github/workflows/rust.yml`) runs `make lint` and `make test` on pull requests. Run both once before finishing a batch, a commit you will push, or a PR; while iterating, run focused tests.

## Commits

Conventional Commits with a scope, for example `feat(ui): ...`, `refactor(agent)!: ...`, `docs(ui): ...`, `build(release): ...` (see `git log`). Use `!` or a `BREAKING CHANGE:` footer for any breaking change to config, the session format or CLI flags: `scripts/release.sh` derives the version and release notes from them, so a missed `!` ships a breaking change as a patch (ADR-0006). The `code-commit` skill validates the message.

## Rebasing

When the base moved (for example, an earlier PR on the branch merged), rebase onto `main` and `git push --force-with-lease`. After resolving conflicts, run `git range-diff` and re-check every branch-touched file that `main` deleted or moved, so no test or change from `main` is dropped.

## Session close (from AGENTS.md)

1. File issues for remaining work.
2. Run quality gates if code changed.
3. Close finished issues, update in-progress ones.
4. `git pull --rebase`, `bd dolt push`, `git push`, then `git status` must show up to date with origin.
5. Clean up stashes and branches, verify, hand off. Work is not done until `git push` succeeds.

## Release pipeline (ADR-0006)

- Start at 0.1.0. During 0.x, `scripts/release.sh` bumps the minor for breaking changes and `feat`, and the patch for everything else. Ship 1.0.0 by explicit decision. From then on, breaking changes bump the major.
- `.github/workflows/release.yml` runs on each push to `main`: it builds `aarch64`/`x86_64` macOS and Linux musl with the version stamped into `Cargo.toml`/`Cargo.lock`, then replaces the one draft GitHub Release with the binaries, checksums, `miso-installer.sh` (`scripts/install.sh`) and notes from the commit messages. Publishing the draft creates the `vX.Y.Z` tag. It needs only `GITHUB_TOKEN`.
- Distribution is GitHub Releases and `cargo install --git`; there is no crates.io publish. Older session files are not migrated.
- Do not hand-edit versions, with one exception: a change that raises `MIN_SUPPORTED` raises the committed version to the same number (ADR-0006). Otherwise get the commit type right and publish the draft.

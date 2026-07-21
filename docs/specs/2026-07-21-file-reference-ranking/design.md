# File Reference Recovery And Ranking

Status: approved

## Problem

The File Reference background scanner can panic after marking its worker running, preventing later requests from starting a replacement worker. Its bare `@` list also favors lexical discovery order rather than files that are most useful during active development.

## Scope

- **In scope:** Recover scanner liveness after panic; rank File References using hidden-path visibility, Git changed/untracked status, modification time, path depth, and fuzzy relevance.
- **Out of scope:** Agent or provider changes, extension allowlists, generated-directory policy, new dependencies, UI redesign, changing scan limits, or automatic retry after a panic.

## User Stories

- As a user, I can open File References after an earlier scanner panic because later requests start a replacement worker.
- As a user, a bare `@` list favors visible, changed, recent, and shallow files.
- As a user, fuzzy query relevance remains the primary ranking signal while useful file metadata breaks ties.
- As a user, hidden paths are last unless I explicitly query for a dot-prefixed path such as `@.env`.

## Context

- `src/ui/realm/model.rs` owns UI-local File Reference worker orchestration through `FileReferenceSearchState`.
- `src/ui/realm/file_reference.rs` walks cwd-relative regular files with `.gitignore` support, caps the scan, and ranks with `nucleo-matcher`.
- The existing `FileReference` value and search results are UI-local. Composer selection inserts only its path as user-authored text.

## Architecture

- A worker-lifecycle guard resets `FileReferenceSearchState::running` if the scanner thread unwinds. Normal idle shutdown disarms the guard after clearing worker liveness.
- File discovery collects modification time, depth, hidden-path status, and best-effort Git changed/untracked status alongside each relative path.
- One NUL-delimited `git status --porcelain` command, scoped to the scan root, annotates discovered paths. If Git is unavailable or fails, discovery uses no Git annotations.
- Bare queries sort by hidden status, Git status, recency, depth, then lexical path. Typed queries use hidden status unless dot-prefixed, then fuzzy score plus basename boost, Git status, recency, depth, then lexical path.

## Trade-offs

- The Git command runs once per background scan and does not block Composer input.
- Modification time approximates recency and can change after checkout or generated rewrites.
- Ranking applies only to the existing bounded candidate set.
- A panic releases worker liveness but does not retry the failed request automatically.

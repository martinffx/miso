# File References

Status: research draft for review

## Problem

Miso's help menu already advertises `@ for file paths`, but the Composer does not currently implement `@` file reference discovery. Users need a fast way to reference files from the current working directory without manually typing exact paths.

The first version should follow the agreed direction from Codex/OpenCode/Zerostack research: typing `@` at a token boundary opens a file picker, the picker fuzzy-matches regular file names or paths scoped to the working directory, and selecting an entry inserts an `@`-prefixed relative path token into the Composer. Structured file attachment or provider-side context injection is out of scope for the initial design unless later research changes that conclusion.

## Research

### Current Miso Composer Flow

- `src/ui/realm/components/composer.rs` owns keyboard interpretation for the Composer and emits `UiMsg` values to the `Model`.
- Plain `Enter` emits `UiMsg::SubmitComposer(text)` without clearing the Composer; clearing is owned by `Model::submit_composer` after the submission is accepted.
- `Shift`/`Ctrl`/`Alt` plus `Enter` inserts a newline, so file picker selection should continue using unmodified `Enter` only while a picker is active.
- `/` at the start of the Composer opens `PickerKind::Commands`; `?` on an empty Composer opens `PickerKind::Help`.
- The Composer tracks a `picker_active` flag. While active, regular typing routes to picker messages instead of directly editing the textarea.
- Existing picker key routing supports `Enter` select, `Esc` and `Ctrl-C` close, `Up`/`Down` and `Ctrl-P`/`Ctrl-N` movement, and character/backspace query edits.
- The current Composer has no command for replacing the active token with selected text. Adding file insertion will need either a new Composer command/message carrying replacement text or a `Model` helper that can mutate Composer state through a focused component command.

### Current Picker Surface

- `src/ui/realm/slash/picker.rs` defines a generic `PickerState` with `PickerKind`, query, selected index, and `PickerItem` rows.
- Existing filtering is simple case-insensitive substring matching over item value, label, and description.
- `src/ui/realm/slash/render.rs` renders picker state into the Status area with Ratatui `List` and `ListState`.
- `Model::view` renders the picker in place of the `Status` row. Picker height is already included in layout metrics through `MAX_PICKER_STATUS_HEIGHT`.
- The help picker already displays `@ for file paths`, so implementing file references aligns UI behavior with existing documentation.
- The current picker module lives under `slash`, but it already serves non-command pickers such as Models, Modes, and Themes. File references can reuse the visual surface while keeping file-search logic outside slash-specific naming.

### Current Model Submission Flow

- `Model::submit_composer` first checks `dispatch(&text)` for slash commands.
- Unknown slash input falls through to ordinary user text.
- Non-empty ordinary input is sent as `Command::Enqueue(UserMessage::new(text.clone()))`, then the Composer is cleared and the turn summary becomes `Streaming`.
- There is no current structured user-input type at the UI-to-Agent boundary. The UI sends only `UserMessage` text.
- If the agent command channel is closed, `submit_composer` preserves Composer input and surfaces a status error.

### Current Agent And Prompt Projection

- `src/agent/types.rs` models each `UserTurn` as one or more `UserItem`s, and each `UserItem` currently contains only `text: String`.
- `UserMessage::new(...)` eventually becomes user-authored text in the Agent-owned `Session`.
- `src/agent/projection.rs` joins user items into plain provider-facing user content with blank-line separators.
- There is no Agent-level file reference, file attachment, MIME type, line range, or source metadata type today.
- Adding structured file context would require extending `UserItem`, session serialization, prompt projection, UI rendering, and provider request handling. That is significantly broader than a v1 picker that inserts a path token into text.

### Current Working Directory Context

- Startup metadata includes `current_working_directory`, displayed in the startup banner.
- `app.rs` populates that metadata from `std::env::current_dir()`.
- The project/session model is scoped by repository identity, but the user's request explicitly scopes file references to the working directory. File search should use the runtime current working directory shown in the startup banner, not the project key, worktree namespace, or repository root.

### Dependency Context

- `Cargo.toml` currently includes Ratatui, Tuirealm, Tokio, and text/UI dependencies.
- It does not include `ignore`, `nucleo`, or another fuzzy-search crate.
- Adding `ignore` would match Codex and Zerostack for `.gitignore`-aware walking.
- Adding `nucleo` is the preferred v1 direction because it matches Codex's true fuzzy matching and supports match indices for future highlighting.
- A minimal local fuzzy scorer would avoid a dependency but risks lower quality than Codex/OpenCode and would need careful ranking tests; this is not preferred for v1.

### Codex Reference Findings

- Codex has a dedicated `codex_file_search` crate and a TUI `FileSearchManager` for `@` file searches.
- The TUI sends every `@token` query change through `AppEvent::StartFileSearch(query)`.
- `FileSearchManager` owns one search session rooted at `config.cwd`, updates the query on each keystroke, and drops the session when the query becomes empty.
- File search uses `nucleo` with `Config::DEFAULT.match_paths()` and optionally computes match indices for UI highlighting.
- Walking uses `ignore::WalkBuilder`, `.hidden(false)`, `.follow_links(true)`, `.require_git(true)`, and respects `.gitignore` by default.
- Returned matches include score, relative path, match type, root, and optional match indices.
- The legacy Codex file popup renders relative paths and replaces the active `@token` with the selected path plus trailing space.
- Codex quotes paths containing whitespace when inserting them, but avoids adding quotes if the path already contains a double quote.

### OpenCode Reference Findings

- OpenCode detects `@` mentions only at a token boundary: start of input or preceded by whitespace, with no whitespace between `@` and the cursor.
- OpenCode's TUI calls `v2.fs.find` with query, limit, and workspace location; files returned by the backend are already fuzzy-ranked.
- The `@` menu combines files, directories, agents, MCP resources, and reference aliases, but files are not re-sorted client-side after backend ranking.
- OpenCode inserts visible `@path` text and records a structured `file` prompt part with a `file://` URL, source path, and optional line range.
- OpenCode supports line ranges with `#start-end` and directory expansion with `@dir/`.
- The structured-file behavior is useful long-term but broader than Miso's current plain-text `UserItem` model.

### Zerostack Reference Findings

- Zerostack starts a file picker when `@` is typed at the beginning of the buffer or immediately after a space.
- It walks `.` with `ignore::WalkBuilder`, respects `.gitignore`, skips dotfiles and dot-directories manually, limits depth to 8, and caps cache size at 200 entries.
- Matching is case-insensitive substring matching over relative paths, not true fuzzy matching.
- The picker runs file walking in a background blocking task when a Tokio runtime is available and shows `scanning files...` while loading.
- Selection replaces `@query` with the selected path text only.
- This is simpler than Codex/OpenCode but does not satisfy the user's explicit fuzzy-matching requirement as well as Codex/OpenCode.

### Implications For This Spec

- V1 can be UI-local: select a relative file path and insert it into the Composer, then let the existing text-only Agent submission path handle it as ordinary user text.
- File search should be scoped to the current working directory and should return relative display/insertion paths.
- V1 should return regular files only; directory insertion and directory expansion are out of scope.
- Selecting a path containing whitespace should insert a quoted File Reference such as `@"path with space.rs"` so it remains one visible reference token.
- Closing the File Reference picker with `Esc` or `Ctrl-C` should leave the typed `@query` text in the Composer unchanged.
- Pressing `Enter` with no selected file match should close the File Reference picker only, leaving `@query` in the Composer and not submitting the Composer.
- While the File Reference picker is open, typed query characters should appear in the Composer after `@` as real user-authored text. This differs from the current slash picker, whose query lives only in picker state.
- `@` trigger detection should open only at the start of Composer text or after whitespace, including newlines, to avoid opening inside email addresses or identifiers.
- A bare `@` with an empty query should show file results immediately, capped to the picker result limit, rather than requiring the user to type a query first.
- File discovery should run asynchronously with caps so large working directories do not block Composer input or Viewport redraws.
- The picker should render up to 10 visible rows and may retain up to 50 ranked matches internally for selection/navigation behavior.
- The picker should reuse Miso's existing Status-area picker surface and keyboard conventions rather than introducing a separate modal system.
- File matching should use `nucleo` rather than the current `PickerState::visible_items()` substring filter.
- File matching should consider the full relative path and apply a basename boost so filename hits outrank weaker directory-only matches while still allowing path-based disambiguation.
- Walking should respect `.gitignore`; `ignore::WalkBuilder` is the obvious dependency if Miso wants Codex/Zerostack-like behavior.
- V1 should skip hidden files and files under dot-directories in addition to respecting `.gitignore`.
- V1 should not follow symlinks while scanning; symlink traversal risks leaving the working-directory scope and introducing cycles.
- Structured file context, line ranges, directories-as-expandable nodes, MCP resources, and agent mentions should remain out of scope for the first file-reference design unless explicitly pulled in later.

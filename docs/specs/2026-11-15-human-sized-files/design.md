# Human-sized files

Epic: bd `miso-7zfa`. Follows PR #57 (`chore/file-size-guard`), which made 1000 lines per `.rs` file (tests included) a hard limit, set 500 as the target ([ADR-0003](../../adr/0003-type-driven-simplification-and-file-size.md)), and allowlisted the 23 files that were over the limit.

## Problem

- 23 `.rs` files are over 1000 lines and 67 are over 500. The worst is `src/ui/realm/model/tests.rs` at 13,211 lines.
- Most of the excess is in test files, which grew because one `tests.rs` per module had no reason to split.
- Four production files are over the limit: `src/ui/realm/model.rs` (3,626), `src/agent/loop_task.rs` (3,087), `src/agent/types/mod.rs` (2,158) and `src/ui/realm/components/prompt.rs` (2,216, half of it inline tests).
- The repo mixes two module file styles: 16 `foo/mod.rs` and 15 `foo.rs` beside `foo/`.

## Scope

**In scope**
- One module file style, `foo.rs` beside `foo/`, enforced by `clippy::mod_module_files`.
- Splitting every oversized test file by behaviour.
- Extracting production modules that are already deep: types with a small interface whose fields can become private.

**Out of scope**
- Redesigning `Session` (97 `pub` methods), the Agent loop (`run_agent_loop` is a single 437-line function) and `Model` (`Pickers`). Each gets its own design spec, done with the user before any code, because finding their deep modules changes interfaces. `src/ui/realm/model.rs`, `src/agent/loop_task.rs` and `src/agent/types.rs` stay on the allowlist: `loop_task.rs` and `types.rs` at lower recorded sizes, `model.rs` unchanged until its own spec.
- Files of 500–1000 lines (the check warns; splitting them is optional).

## Why not split the production files by moving impl blocks

A Rust child module sees its ancestors' private items, including private struct fields. Moving `impl Session` blocks into child files hides nothing and keeps the 97-method interface, so only the line count drops. Grouping the loop's free functions into files with `pub(super)` on everything creates modules whose interface is as large as their implementation: they fail the deletion test, and `anti-patterns.md` names this as "splitting a file only because it is long". So production code moves only where a type already has a small interface. Privacy then enforces the seam.

## Design rules

1. **Module style.** Use `foo.rs` beside `foo/`, never `foo/mod.rs`. Add `[lints.clippy] mod_module_files = "warn"` to `Cargo.toml`; `make lint` runs with `-D warnings`, so it fails.
2. **Move verbatim.** Move whole items (with their attributes and doc comments) without changing their bodies. Allowed edits are `mod` declarations, `use` lines, visibility, and making fields private in an extracted production module.
3. **Test files.** A test module `foo/tests.rs` keeps its shared fixtures and helpers and declares topic modules in `foo/tests/<topic>.rs`. Each topic file starts with `use super::*;`. Fixtures need no visibility change, because children see their parent's private items. If the helpers are over 500 lines, put them in `foo/tests/support.rs` (or a `support/` module) and glob-import them in `tests.rs`. Topics are contiguous runs of the original file, keeping its `// ---` sections, and are named for the behaviour they cover using glossary terms. The same rule applies to `rule_tests.rs`, `root_subagent_tests.rs` and `registered_tests.rs`.
4. **Integration tests.** `tests/agent_loop.rs` loads files with `#[path]`, and nested `mod` declarations in a `#[path]` file resolve relative to that file's directory. So declare new topic files with an explicit `#[path = "…"]`, and keep `common`'s public paths (`crate::common::*`) unchanged by re-exporting from its submodules.
5. **Inline tests.** Move an inline `mod tests { … }` to a sibling `tests.rs`, or a `tests.rs` plus `tests/` if it's over 1000 lines. `#[cfg(test)] mod tests;` stays.
6. **Production extraction.** The new module owns its type and the type's fields are private. It exposes only the methods its callers already use, at the narrowest visibility that compiles (`pub(super)` before `pub(crate)`). It doesn't reach back into the parent's state types.
7. **Size.** Every new or touched file is ≤1000 lines and aims for ≤500. Each task updates `scripts/file-size-allowlist`: it removes entries that drop under 1000 and lowers the recorded size of files still over.
8. **No behaviour change.** Never delete, skip or weaken a test. The counts from `cargo test --locked -- --list` and `cargo test --locked --all-features -- --list` (2,168 each at the start) stay the same.

## Extractions

| From | New module | Moves | Interface |
|---|---|---|---|
| `src/agent/loop_task.rs` | `loop_task/tool_call_assembly.rs` | `ToolCallAssembly` | `new`, `start`, `append_delta`, `complete`, `take_admissible`, `fail_incomplete`, `has_calls`, `calls_seen`, `overflowed`, `fail`: whatever the loop calls today |
| `src/agent/loop_task.rs` | `loop_task/call_state.rs` | `CallState`, `CallPhase` (`WorkState` stays in `loop_task.rs`: it is unrelated to the call state) | The stream methods the loop calls (`start_stream`, `end_stream`, `cancel_stream`, `stop_stream`, `drop_all`, `interrupt_pending`, `clear_interrupt`, `is_streaming`, `tools`); fields private where callers allow |
| `src/agent/loop_task.rs` | `loop_task/rule_watch.rs` | `RuleWatch` | `new`, `is_active`, `changed` |
| `src/ui/realm/components/prompt.rs` | `prompt/wrap.rs` | `wrap_to_width`, `split_graphemes`, `wrapped_lines`, `hanging_lines` | The functions `prompt.rs` calls |
| `src/ui/realm/components/prompt.rs` | `prompt/render.rs` | The second `impl PromptPanel` block (rendering: `tab_strip`, `body_lines`, `banner_height`, `option_lines`, `footer`, `note_rows` and the draw entry points) | Unchanged public methods. **Exception to rule 6 and the impl-block rationale above:** this is a locality split along the existing render block, not a privacy seam. `view` still writes the panel's Arming state (`Disarmed`, `ShownAt`, `drawn`), while the rest of the arming rule stays in `prompt.rs`. It does hide the line builders from key handling. |
| `src/agent/types.rs` | `types/durable.rs` | `TryFrom<RawSession> for Session`, `DurableParts`, `DurableTurn`, `validate`, `SessionValidationError` and its helpers | `TryFrom`, `SessionValidationError` (re-exported at its current path) |

A field that a caller still reads directly stays as visible as it is. Record it in the task's notes for the follow-up design spec rather than redesigning the caller.

## Preserved behaviour

- All tests pass with identical counts in both feature sets.
- Public paths (`miso::agent::loop_task::*`, `miso::agent::types::*` and the rest) are unchanged.
- No change to the Session format, config, CLI or UI.

## Validation

- After each task: `make lint` (fmt, Clippy for both feature sets including `mod_module_files`, and the size check) and `make test` pass, and the test counts are unchanged.
- At the end: the allowlist holds only `src/ui/realm/model.rs`, `src/agent/loop_task.rs` and `src/agent/types.rs`, with `loop_task.rs` and `types.rs` at lower recorded sizes and `model.rs` unchanged, and no new errors.

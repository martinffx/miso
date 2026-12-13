# Unattended Decisions

## T2a: plan names src/keymap/keymap.rs; clippy module_inception rejects it

- **Answer:** the Keymap type lives in `src/keymap/map.rs`; later tasks that list `src/keymap/keymap.rs` mean this file.
- **Why:** `clippy::module_inception` fails `make lint` (`-D warnings`) for `keymap/keymap.rs`; the type name and API are unchanged.
- **Source:** Loop batch 1

## T6b: modified arrows began recalling Composer History through the modifier fallback

- **Answer:** history recall (and the Agents shortcut) use only chords bound directly: `Keymap::resolve_exact` with no fallback. Modified arrows still move the cursor through the fallback.
- **Why:** `plan.json` preserved_behavior lists four behaviour changes and this is not one; `chord.rs` says the fallback applies only when a chord "has no binding of its own"; the old `modified_arrows_do_not_recall_history` test is restored.
- **Source:** Loop batch 2

## T7: a Key Sequence bound to picker.commands / picker.help / picker.files

- **Answer:** a completed sequence runs the same guarded opener a single key does (`/` at draft start, `?` on an empty draft, `@` at a word start); when the guard fails it does nothing (the last key of a sequence is never typed). `/` and `@` openers check `admits` before typing.
- **Why:** design.md "The guards stay"; the Command and File pickers read their query from the typed `/` or `@` (`composer_picker.rs` `query_at`); Help stays reachable anywhere through `command.help`.
- **Source:** Loop batch 2

## T7: Esc as a continuation of a Key Sequence

- **Answer:** Esc (with any modifiers) while a prefix is pending always cancels it; documented in usage.md, not rejected at parse time.
- **Why:** design.md US-2 and the resolve order make Esc cancel; rejecting `esc` in sequences would change the agreed `[keybinds]` syntax.
- **Source:** Loop batch 2

## T6b: Ctrl+Shift+letter now acts like Ctrl+letter

- **Answer:** accepted. Ctrl+Shift+T toggles the Checklist and Ctrl+Shift+N/P reach history recall, because a Chord ignores Shift on characters.
- **Why:** T1's agreed normalisation (`ctrl+shift+b` equals `ctrl+b`, design.md Architecture > chord.rs); main required exactly CONTROL for these keys. Harmless and consistent across every binding.
- **Source:** Loop batch 2

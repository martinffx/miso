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

## Final review round 1

## src/ui/CONTEXT.md:127: **Action** is defined twice (keymap here, Agent request at src/agent/CONTEXT.md:251)

- **Answer:** the keymap term is **Key Action** and the type `crate::keymap::KeyAction` (with `Entry::KeyAction`); design.md's `Action` (Architecture, Terminology) means `KeyAction`. Config IDs, error text, user docs and `PickerKind` are unchanged.
- **Why:** CLAUDE.md defines each term once in its owning CONTEXT.md, and the Agent glossary owns **Action** (`crate::agent::protocol::Action`, also imported by UI code); the type is internal, not part of the `[keybinds]` contract.

## src/config.rs:570: design.md:149 asks for `RawConfig.keybinds`, but a RawConfig field makes keybind errors ParseError where design.md:150 and :246 require Validation

- **Answer:** won't fix: `[keybinds]` stays parsed in `load_with_state_from_env` before `parse_table`, mapping KeymapError to ConfigError::Validation; a `review-decision:` comment above the `parse_keybinds` call records why.
- **Why:** serde `try_from` turns any TryFrom error into a toml error that `parse_table` maps to ConfigError::ParseError, so the field and the API Design's Validation contract cannot both hold; plan T3 chose no field.

## src/keymap/map.rs:79: public items only tests use (`Keymap::leader`, `KeymapError::entry`, `ParseChordError::text`, `ModeLineKeys: Default`)

- **Answer:** deleted; tests assert through `resolve`, `Display` and an explicit `ModeLineKeys { exit: None, cycle: None }`.
- **Why:** no production caller; design.md's Keymap interface is parse/resolve/continuations/keys_for/Default; each fact stays tested through behaviour.

## src/ui/realm/components/config_prompt.rs:204: the /config inline editor ignores `[keybinds]` editor.* bindings

- **Answer:** ConfigPrompt selects `keymap` from the UI Store and passes it to its panel through `PromptPanel::with_keymap`; `PromptPanel::new` keeps its T5 shape; one ConfigPrompt test proves a rebound edit applies.
- **Why:** design.md US-5 makes every text edit rebindable and the config editor shares the PromptPanel TextEditor with the notes; plan T5's "config_prompt keeps the default" left it the only prompt editor ignoring user bindings.

## Grill (human, 2026-12-13)

Supersedes the config half of "T6b: Ctrl+Shift+letter now acts like Ctrl+letter" (a key event with Ctrl+Shift+letter still equals `ctrl+letter`; config no longer spells it) and "T7: Esc as a continuation of a Key Sequence" (config no longer accepts it).

### User entries win over default keys

- **Answer:** a default whose sequence equals, is a prefix of, or extends any user sequence is dropped silently; the action keeps its other defaults. Clashes between two user entries stay errors; default-versus-default clashes (only via the leader) stay errors named after `leader`.
- **Why:** a user rebinding a key should not have to unbind every default that happens to share it.
- **Source:** Human grill

### The leader chord alone cannot be bound

- **Answer:** a user alternative that is exactly the leader chord (`"ctrl+x"`, `"<leader>"`) is an error: `"ctrl+x" is the leader`. Only while a leader is set.
- **Why:** the leader is the prefix of every leader sequence, so binding it alone could never complete or would shadow them all.
- **Source:** Human grill

### Shift on a character is rejected in config

- **Answer:** `shift+m`, `ctrl+shift+b`, `alt+shift+x` fail to parse with `shift cannot modify a character; use the character`. `shift+tab`, `shift+enter`, `shift+home` still parse. Key-event normalisation is unchanged.
- **Why:** terminals do not report Shift on characters reliably, so such a binding either never fires or silently equals the plain key.
- **Source:** Human grill

### Esc after the first key of a sequence is an error

- **Answer:** `esc cancels a sequence`: any `esc` (with any modifiers) after the first chord is a config error. A single-chord `esc` binding stays valid.
- **Why:** Esc cancels a pending sequence, so such a sequence could never complete.
- **Source:** Human grill

## Grill (human, 2026-12-14)

### miso-06d7: unquoted dotted action IDs

- **Answer:** `command.model = ...`, `"command.model" = ...` and a `[keybinds.command]` section are one entry: one level of sub-table flattens into `group.name`. Deeper nesting is "expected a string"; the same action in two forms is `<id> set twice`.
- **Why:** the unquoted form is the natural TOML spelling and failed as `keybinds.command: unknown action`.
- **Source:** Human grill

### miso-acf1: Shift+Tab with extra modifiers

- **Answer:** BackTab falls back like the other named keys, so Ctrl/Alt+Shift+Tab cycle the mode, as on main.
- **Why:** an unintended regression, not one of the plan's accepted behaviour changes.
- **Source:** Human grill

### miso-u9cl: modifier fallback that would start a sequence

- **Answer:** `Keymap::resolve` takes the bare-key fallback only when it is Bound; with `tab t` bound, `ctrl+tab` is Unbound.
- **Why:** a fallback Prefix recorded the modified chord as pending and swallowed the next key.
- **Source:** Human grill

### miso-zxi0: which-key on narrow terminals

- **Answer:** when no multi-column layout fits, one column of every entry; it may exceed MAX_ROWS (the footer slot clamps height). No paging.
- **Why:** clipping hid keys; paging would need a new key and state.
- **Source:** Human grill

### miso-l06z: Alt+Backspace with extra modifiers

- **Answer:** Backspace with Alt plus other modifiers falls back to `alt+backspace` (delete word), as on main; `ctrl+backspace` is unchanged.
- **Why:** an unintended regression; one narrow fallback rule, no editor change.
- **Source:** Human grill

### miso-8u8b: composer.newline takes single keys

- **Answer:** `composer.newline` joins the single-key actions; a sequence for it is a Validation error.
- **Why:** the note editor resolves single chords only, so a sequence could never complete there.
- **Source:** Human grill

### miso-zmwr: prefix-conflict errors name the actions

- **Answer:** `"<short>" (<action>) is a prefix of "<long>" (<action>)`, matching the same-sequence message.
- **Why:** a clash such as `leader = "ctrl+a"` was unactionable without the colliding action.
- **Source:** Human grill

## Rebase onto main (2026-12-14)

### verbose.toggle added

- **Answer:** Ctrl-O (Verbose Mode, `UiAction::ToggleVerbosity`) is the rebindable action `verbose.toggle`, default `ctrl+o`, handled in the Composer's resolution match beside `checklist.toggle`; the hard-coded block is gone.
- **Why:** main added Ctrl-O as a hard-coded key; every Composer key is rebindable, and a hard-coded one ate user bindings.
- **Source:** Rebase

### Checklist paging actions removed

- **Answer:** `checklist.page_up` and `checklist.page_down` (`KeyAction::ChecklistPage`) are removed and are now unknown actions.
- **Why:** main removed Checklist paging (`UiAction::PageChecklist` is gone).
- **Source:** Rebase

### Down on an empty draft views the first Agent Row

- **Answer:** Down on an empty draft now views the first Agent Row (main's Agent Rows), only on plain Down, replacing the branch's "any cursor-down opens the Agents picker" change.
- **Why:** main's Agent Rows replaced the Agents picker shortcut; the rebase kept main's behaviour in the Composer's history step.
- **Source:** Rebase

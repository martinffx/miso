# Keybindings

## Problem

- Every key in Miso is a hard-coded `match` (`composer.rs` `key_to_action`, `text_editor.rs`
  `EditAction::from_key`, inline matches for `/`, `?`, `@`, Ctrl-T, history). Users cannot
  rebind anything.
- Built-in slash commands (`/model`, `/theme`, `/config`, ...) have no key: the only way in is
  typing `/` and picking.
- Users who live in the terminal expect opencode-style configurable keys with a leader key and a
  which-key popup that shows what comes next.

## Scope

- **In scope:**
  - A `[keybinds]` table in `miso.toml`: action ID → comma-separated key sequences; `"none"`
    unbinds.
  - A leader key (default `ctrl+x`), referenced as `<leader>`.
  - Key sequences up to leader + 3 keys (`ctrl+x t y u`), so bindings can be grouped.
  - A which-key popup that appears instantly on a pending prefix, with no timeout.
  - A `command.<name>` action for every built-in slash command, bound by default.
  - Rebindable Composer actions and text-editing actions; defaults are today's keys.
  - Hints that name a bindable action's key show the configured key.
- **Out of scope:**
  - Picker, prompt, inspector and permissions-panel navigation, including Esc/Ctrl-C inside
    prompts (stay hard-coded).
  - Binding Skills.
  - Editing keybindings in the `/config` panel (TOML only).
  - A leader timeout.
  - TOML arrays or per-binding option objects as values.

## User Stories

- **US-1** (must): As a user, I want to set `[keybinds]` in `miso.toml`
  (`"command.model" = "<leader>m,ctrl+o"`), so that my keys do what I expect.
  - Given a valid binding, when I press it in the Composer, then its action runs, and the
    action's default keys no longer trigger it.
  - Given `"none"` (or `""`), then the action has no key.
  - Given a user entry whose sequence equals, begins or extends a default's, then the default is
    dropped silently and the entry wins; the action keeps its other defaults.
  - Given an unknown action ID, a malformed key, `shift+` on a character, `esc` after the first
    key of a sequence, a sequence that is only the leader, a sequence longer than leader + 3, two
    user entries on one sequence, or one user sequence that is a prefix of another, then config
    load fails with an error naming the entry.
- **US-2** (must): As a user, I want a leader key and nested sequences, so that I can group
  bindings.
  - Given a bound prefix, when I press it, then nothing runs and Miso waits for the next key with
    no timeout.
  - When I complete a sequence, then its action runs.
  - When I press Esc or a key that continues no sequence, then the sequence is cancelled and that
    key is not typed.
- **US-3** (must): As a user, I want a which-key popup, so that I need not memorise sequences.
  - Given a pending prefix, then the Status Bar slot lists `key → description` for every next
    key, and `key → +label` for a group.
  - When the sequence completes or is cancelled, then the popup closes.
- **US-4** (must): As a user, I want every built-in slash command bound by default, so that I
  never need to type `/`.
  - `command.<name>` exists for help, clear, quit, model, provider, theme, mode, agents,
    permissions, config, restart and exit.
  - When I press a command's binding, then it runs exactly as if I had chosen it in the Command
    Picker, and my draft is untouched.
  - Defaults are `<leader>` + a letter (see API Design).
- **US-5** (must): As a user, I want Composer and editing actions rebindable, so that the whole
  input is mine.
  - Submit, newline, interrupt (Esc), cancel (Ctrl-C), mode cycle, Checklist toggle and paging,
    the `/` `?` `@` pickers and every text edit (cursor, word, line, delete) have action IDs.
  - Editing bindings also apply in the approval and question notes, which share the text editor.
  - Typing printable characters and Backspace stay built in; a binding on a bare printable key
    takes precedence over typing it.
  - Up/Down history recall happens at the edge of whatever keys `editor.cursor.up` /
    `editor.cursor.down` are bound to.
  - Behaviour change: today only plain Down on an empty draft opens the Agents picker (Ctrl-N
    does not). That special case is dropped: any `editor.cursor.down` key at the bottom edge with
    no newer history on an empty draft opens it. `command.agents` also has its own key.
- **US-6** (should): As a user, I want hints to show my keys, so that the UI tells the truth.
  - The Ctrl-C exit hint, the Checklist `Ctrl+T` hint and the Mode Line Shift+Tab hint render the
    configured key, and are omitted when the action is unbound.

## Constraints

- ADR-0003: parse at the boundary (config load); 1000-line hard limit per file. `src/config.rs`
  is 891 lines, so parsing must live outside it.
- ADR-0008: the keymap is a leaf module with no dependency on `src/ui`; the UI consumes it.
- ADR-0014: state the layout reads (the pending prefix) lives in the UI Store; components select
  it in their draw.
- Modified Enter (`shift+enter`, `ctrl+enter`) is only reported by terminals with the Kitty
  keyboard protocol (`terminal.rs` enables `DISAMBIGUATE_ESCAPE_CODES` when supported).

## Context

Keys are handled where they land today:

- `Composer::on` (`src/ui/realm/components/composer.rs:503-621`) checks lock, paste, modal and
  Composer Picker, then history (`history_step`), then `key_to_action` (Enter, Ctrl-C, Esc,
  BackTab, falling through to `EditAction::from_key`), then Checklist keys (`checklist_key`),
  then the `/` `?` `@` picker openers with their draft-position guards.
- `EditAction::from_key` (`text_editor.rs:55-100`) is the Emacs-style editing table, shared by
  the Composer and the approval/question notes. `EditAction::typed` handles printable chars and
  Backspace.
- Pickers, prompts, the inspector and the permissions panel match keys locally and are out of
  scope.

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Config parse | `RawConfig` → `Config`, `parse_table`, `ConfigError::Validation` (`src/config.rs`) | modify: one field, one call | `[keybinds]` table (US-1) |
| Composer key table | `key_to_action`, `ComposerAction`, `checklist_key`, `/ ? @` matches, `history_step` (`composer.rs`) | modify: resolve through the Keymap | rebindable Composer actions (US-5) |
| Edit key table | `EditAction::from_key` (`text_editor.rs`) | modify: `EditAction::from(EditCommand)`; `typed` stays | rebindable editing (US-5) |
| Running a built-in | `send_submission` + `local_builtin` (`src/ui/realm/submit.rs`); `SubmissionSource::Picker` leaves the draft alone | reuse | bound commands (US-4) |
| Command list | `registry::commands()`, `SlashCommandId` (`src/command/registry.rs`) | reuse | `command.<name>` IDs (US-4) |
| Interrupt | `Interrupter::press(InterruptSource)` (`src/ui/realm/interrupt.rs`) | reuse | bindable interrupt / cancel (US-5) |
| Value threaded to UI | theme: `main.rs:339` → `ClientInputs` → UI Store `ActiveTheme` (`src/ui/store/ui.rs`) | reuse path | Keymap reaches components |
| Footer panel | a non-modal Composer Picker takes the Status Bar slot (`app.rs:76-180`, `layout.rs:33-198`) | reuse slot | which-key (US-3) |
| Hints | literals in `views/footer.rs:132`, `views/checklist.rs:119`, mode line | modify | hints follow keymap (US-6) |
| Key, sequence, leader model | none | new: `Chord`, `Action`, `Keymap` | configurable sequences (US-1, US-2) |
| Pending sequence | none | new: UI Store field | which-key, sequences (US-2, US-3) |
| Which-key view | none | new: `WhichKey` component | US-3 |

## Architecture

### `src/keymap/`: leaf module, functional core

No dependency on `src/ui`. It uses `tuirealm::event` key types only as plain data.

- **`chord.rs`**: `Chord` (key + modifiers).
  - Parses `ctrl+x`, `alt+backspace`, `shift+enter`, `esc`, `?`, `comma`, and `<leader>` (inside
    a sequence).
  - Normalises key events the way matching does today: a char under Ctrl/Alt matches
    case-insensitively, and Shift is ignored on chars (so `?` matches with or without Shift).
    `shift+tab` is BackTab. Config is stricter: `shift+` on a character (`shift+m`,
    `ctrl+shift+b`) does not parse; write the character.
  - `Display` renders hints (`Ctrl-X`, `Shift+Tab`).
- **`action.rs`**: the `Action` enum and one const table of `id ↔ Action ↔ description ↔ default
  keys`.
  - `Command(SlashCommandId)`: `command.<name>`, one per `registry::commands()` entry.
  - Composer actions: `Submit`, `Newline`, `Interrupt`, `Cancel`, `CycleMode`, `ChecklistToggle`,
    `ChecklistPage { down }`, `OpenPicker(Commands | Help | Files)`.
  - `Edit(EditCommand)`: `EditCommand` is the keymap's own enum of editing intents (cursor,
    word, line, delete, tab), so the module needs nothing from the UI.
- **`keymap.rs`**: `Keymap`.
  - `Keymap::parse(Option<&toml::Table>) -> Result<Keymap, KeymapError>`: starts from the
    defaults and replaces each named action's keys with the user's. It validates: known IDs,
    well-formed chords, at most leader + 3 chords, no sequence bound twice, no sequence a prefix
    of another, no `<leader>` while leader is `"none"`, `editor.*` bound to single chords.
  - `resolve(pending: &[Chord], chord: Chord) -> Resolution`: `Bound(Action)`, `Prefix`, or
    `Unbound`.
  - `continuations(pending) -> Vec<(Chord, Entry)>`: `Entry` is an action's description, or a
    group shown as `+label`. The label is the namespace shared by the action IDs under the group
    (e.g. `+theme`), else `+N` (its binding count).
  - `keys_for(Action) -> Option<&Sequence>`: the first binding, for hints.
  - `Default` is the default keymap.

### Config: the external seam

`RawConfig.keybinds: Option<toml::Table>` is parsed in `parse_table` into `Config.keymap: Keymap`.
`KeymapError` maps to `ConfigError::Validation` with a message naming the entry. This adds about
10 lines to `config.rs`.

### UI Store

- `keymap: Arc<Keymap>`, set once from `ClientInputs` the way the theme is.
- `pending: Option<Pending>` (the chords pressed so far), changed by `UiAction::KeyPending(chord)`
  and `UiAction::ClearPending`. It lives here because the layout and which-key read it.

### Composer

`on()` keeps its lock, paste, modal and Composer Picker handling. A remaining key resolves
against the pending prefix:

1. A pending prefix and Esc: clear pending.
2. `Prefix`: dispatch `KeyPending`.
3. `Bound(action)`: clear pending, then run it:
   - `Command(id)`: `send_submission("/<name>", SubmissionSource::Picker)`, which leaves the
     draft alone and opens or sends exactly as the Command Picker does.
   - Composer actions: the existing methods (`submit`, `interrupt`, `cycle_mode`, Checklist
     dispatches, picker openers). The guards stay: `/` opens only at the start of the draft,
     `?` only on an empty draft, `@` only at a word start, otherwise the key is typed.
   - `Edit(cursor up/down)` at the vertical edge: history recall (US-5). Other edits go to the
     editor when it admits them.
4. `Unbound` with a prefix pending: clear pending and swallow the key.
5. `Unbound` otherwise: `EditAction::typed` (printable chars, Backspace).

While locked, only `Interrupt` and `Cancel` run; everything else is dropped. This deletes
`key_to_action`, `checklist_key`'s key match, the `/ ? @` key matches and `history_step`'s key
match, so `composer.rs` shrinks.

### TextEditor and notes

`EditAction::from_key` is replaced by `From<EditCommand> for EditAction`. The approval and
question notes resolve single chords through the UI Store's keymap and apply only `Edit` actions.

### Which-key

`src/ui/realm/components/which_key.rs` selects `pending` and `keymap` from the UI Store, renders
`continuations` and implements `Measure`. While a prefix is pending, `app.rs` draws it in the
Status Bar slot with the same footer sizing as a non-modal picker (capped at 10 rows, entries in
columns when more). A picker and which-key never coexist: keys reach the keymap only while no
picker is open.

### Hints

`views/footer.rs` (Ctrl-C again to exit), `views/checklist.rs` (Ctrl+T) and the mode line
(Shift+Tab) render `keys_for(action)` and omit the hint when the action is unbound.

### Modules grown

| Existing module | Gains |
|---|---|
| `src/config.rs` | `keymap` field and one parse call |
| `src/ui/store/ui.rs` | `keymap`, `pending`, `KeyPending` / `ClearPending` |
| `src/ui/realm/components/composer.rs` | resolve-and-dispatch replaces its key matches (net smaller) |
| `src/ui/realm/components/text_editor.rs` | `From<EditCommand>` replaces `from_key` |
| `src/ui/realm/app.rs`, `layout.rs` | which-key in the footer slot |
| `views/footer.rs`, `views/checklist.rs`, mode line | hint text from the keymap |
| `permission_prompt.rs`, `question_prompt.rs` | note editing via the keymap |

### Test seams

- `keymap`: pure tests through `parse`, `resolve`, `continuations` and `keys_for`, including
  every validation error.
- Composer: key events in, with a custom keymap in the UI Store; assert UI Store dispatches,
  submissions and draft.
- Which-key: render into a test frame.
- Config: a bad `[keybinds]` fails load with the entry named.

### Terminology

New terms for `src/ui/CONTEXT.md`, added at implementation: **Keymap** (the resolved bindings),
**Action** (a bindable thing Miso can do, named by an action ID), **Key Sequence** (one or more
chords bound to an Action), **Leader** (the configurable first chord of grouped sequences),
**Pending Prefix** (a partly typed Key Sequence), **Which-key** (the popup of a Pending Prefix's
continuations).

## API Design

No protocol, Agent or provider changes. The contract is the `[keybinds]` config table.

### Syntax

```toml
[keybinds]
leader = "ctrl+x"
command.model = "<leader>m,ctrl+o"   # alternatives: comma-separated
command.theme = "<leader>t y"        # sequence: space-separated, at most leader + 3
composer.cycle_mode = "none"         # "none" or "" unbinds
```

- Action IDs are dotted, which TOML reads as nested tables. Exactly one level of sub-table is
  flattened into `group.name`, so `command.model`, `"command.model"` and a `[keybinds.command]`
  section are the same entry; setting one action in two forms is `command.model set twice`.

- chord = `(ctrl|alt|shift)+…key`. The keys are `a`–`z`, `0`–`9`, any single punctuation char,
  `comma`, `space`, `enter`, `esc`, `tab`, `backspace`, `delete`, `up`, `down`, `left`, `right`,
  `home`, `end`, `pageup`, `pagedown` and `f1`–`f12`.
- Values are strings. A user entry replaces that action's defaults entirely. A default whose
  sequence equals, is a prefix of, or extends a user sequence is dropped silently (the user wins);
  the action keeps its other defaults. `esc` may only be a single-key binding: it cannot follow
  another key in a sequence (Esc cancels a sequence). The leader chord alone cannot be bound
  while a leader is set.
- Errors are `ConfigError::Validation`, one per first failing entry. They cover: unknown action
  ID; unknown key (`keybinds."command.model": unknown key "ctl+m"`); `shift+` on a character
  (`"shift+m": shift cannot modify a character; use the character`); `esc cancels a sequence`;
  `"ctrl+x" is the leader`; sequence too long; between two user entries only, `"ctrl+o" bound
  to both command.model and command.mode` and `"alt+n" (command.model) is a prefix of "alt+n y" (command.theme)`; `<leader>` used while leader is "none"; `editor.*`, `composer.newline`, `composer.interrupt` and `composer.cancel` take single keys.

### Defaults

| ID | Default |
|---|---|
| `leader` | `ctrl+x` |
| `command.help` / `clear` / `quit` / `model` / `provider` / `theme` | `<leader>h` / `<leader>n` / `<leader>q` / `<leader>m` / `<leader>p` / `<leader>t` |
| `command.mode` / `agents` / `permissions` / `config` / `restart` / `exit` | `<leader>o` / `<leader>a` / `<leader>s` / `<leader>c` / `<leader>r` / `<leader>x` |
| `composer.submit` | `enter` |
| `composer.newline` | `shift+enter,ctrl+enter,alt+enter` |
| `composer.interrupt` | `esc` |
| `composer.cancel` | `ctrl+c` |
| `composer.cycle_mode` | `shift+tab` |
| `checklist.toggle` / `checklist.page_up` / `checklist.page_down` | `ctrl+t` / `pageup` / `pagedown` |
| `picker.commands` / `picker.help` / `picker.files` | `/` / `?` / `@` |
| `editor.cursor.left` / `right` / `up` / `down` | `left,ctrl+b` / `right,ctrl+f` / `up,ctrl+p` / `down,ctrl+n` |
| `editor.line.start` / `editor.line.end` | `home,ctrl+a` / `end,ctrl+e` |
| `editor.word.back` / `editor.word.forward` | `alt+b` / `alt+f` |
| `editor.delete.forward` | `delete,ctrl+d` |
| `editor.delete.word_back` / `editor.delete.word_forward` | `ctrl+w,alt+backspace` / `alt+d` |
| `editor.delete.to_end` / `editor.delete.to_start` | `ctrl+k` / `ctrl+u` |
| `editor.tab` | `tab` |

`command.restart` and `command.exit` are accepted in every build and behave as their slash
commands do in that build. `README.md` and `docs/usage.md` gain a Keybindings section.

## Data Model

None. Keybindings are read from `miso.toml` at load; nothing is persisted and there is no
migration.

## Trade-offs

- **Global key router** (a component resolves every key first and sends actions): uniform, but
  rewires every component including out-of-scope navigation. Rejected.
- **opencode's flat leader + one key**: simpler trie, but nested groups up to leader + 3 were
  asked for.
- **Leader timeout**: rejected; an instant which-key with no timeout is simpler and does not
  punish slow readers.
- **Parsing in the UI at client start**: rejected; parsing at config load keeps one boundary, so a
  bad `[keybinds]` fails like any other config error, in the daemon as in the client.
- **TOML arrays and per-binding objects**: no current need.
- **Known limitations**:
  - Prompt, picker, inspector and permissions keys stay hard-coded; a user who rebinds
    `composer.interrupt` still uses Esc inside a prompt.
  - Terminals without the Kitty protocol cannot report `shift+enter` / `ctrl+enter`; such
    bindings never fire (as today).
  - A binding on a bare printable key wins over typing it; validation does not stop it.
  - Which-key is capped at 10 footer rows; the 12-entry default leader page fits in two columns.

## Open Questions

None.

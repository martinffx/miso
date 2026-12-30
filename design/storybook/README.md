# Miso TUI Storybook mock

## Run

```bash
make storybook   # from the repo root: bun install, then Storybook on http://localhost:6006
```

Needs bun, plus Node 20.19+ or 22.12+ when node is on PATH.

Open `components/Root` for the interactive layout (click the grid for keyboard focus): type and press Enter, include "run" to raise an approval, press Ctrl-C twice to see the Exit Confirmation.

## TS and Rust mapping

Each mirrored TS file maps to a Rust file under `crates/ui/` (type and variant names are verbatim):

- `components/*.tsx` → `crates/ui/views/src/*.rs`
- `realm/` → `crates/ui/app/src/realm/`
- `views/`, `store/` → `crates/ui/components/src/`, `crates/ui/store/src/`
- `theme.ts` → `crates/ui/components/src/theme.rs`
- `agent/` → `crates/agent/loop/`
- `components/root.tsx` → `src/ui/realm/model.rs` (the Model; there is no root.rs)
- `tui/` → ratatui primitives (no Rust file)
- `fixtures/` and the fake Agent → none

Line 1 of each mirrored file names its Rust file.

| TS | Rust |
|---|---|
| `<Viewport width height>`: monospace grid, 1 cell = 1ch; `height` is the frame's rows | the terminal window size |
| `<FullHeight fill>`, `<Fill follow>` | the root `Layout::fill`: the Transcript over every spare row |
| `<Column style>` | `Layout::vertical` with `Constraint::Length` rows; `style` is `Paragraph::style` |
| `<Line>`, `<Span style="accent_bold">` | `Line`, `Span::styled(.., theme.accent_bold)` |
| `<Panel title style>` | `Block::bordered().title(..).border_style(..)` |
| `<NestedArea width>` / `useArea()` giving `{width, height}` | the inner `Rect` of a Block / the `area: Rect` passed to `view` |
| `useKeys(handler, active)`, `Key` | `Component::on(&Event)`, crossterm `KeyEvent`; `active` mirrors `sync_focus` |
| `useState` | View struct field (draft, selected tab) |
| `useMemo` | `Memo` |
| `useEffect`: the 250 ms interval; the blocks effect | the `Tick` subscription / `PHASE_PERIOD` (`model.rs`); `take_awaiting` (`model.rs`) |
| `AgentStoreProvider`, `useAgentStore(selector)`, `useAgentDispatch()` | `Shared<AgentStore>`: `select` over the published Session, `dispatch(Command) -> bool` |
| `UiStoreProvider`, `useUiStore(selector)`, `useUiDispatch()`, `UiAction`, `reduce` | `Shared<UiStore>`, `UiAction`, the pure `reduce` in `store/ui.rs` (subset: `phase`, `awaiting`, `git`, `exit`, `transcript`) |
| `screen(session, ..)` in `store/screen.ts` | `store/screen.rs`: `Screen{base, prompt, keys}`, derived each render and never stored |
| `UiMsg` (`SubmitComposer`, `Decide`, `Interrupt(CtrlC \| Esc)`) | `realm/types.rs` `UiMsg`, a subset |
| `Command` (`SubmitComposer`, `ToolApproval`, `Cancel`, `SessionCommand` wrapper) | `agent::protocol::Command`, a subset |
| Selectors (`useStatusBarProps`, `useActivityProps`, `useModeLineProps`) in the component file | the `*_props` selectors in the View file |
| Style names in `theme.ts` (`accent_bold`, `diff_add`, ..) | `UiTheme` fields in `crates/ui/components/src/theme.rs` |

How `root.tsx` mirrors the Model: `SubmitComposer` becomes `Command::SubmitComposer` and sets `Awaiting`; `Decide` becomes `SessionCommand{ToolApproval}`; an interrupt with a prompt shown sends `SessionCommand{Cancel}`, and with a turn working sends `Cancel`; an idle Ctrl-C arms the Exit Confirmation for 1.5 s and a second one logs `quit` (the mock cannot exit). Every `UiMsg` and `Command` is logged to the Actions panel.

## Port a mock component to tuirealm

1. Create the Rust file at the path the mock file mirrors; keep the type, props and selector names.
2. Replace each primitive with its Rust construct from the table; style names map to `UiTheme` fields.
3. Turn `useState` into struct fields, `useMemo` into `Memo`, store hooks into selectors over the shared stores.
4. Turn `useKeys` into `Component::on`, and each `onMsg(UiMsg)` into the returned `UiMsg`; map it to a `Command` in `Model::update`.
5. Drop the fake Agent: the real Agent publishes the Session.

## Port a Rust View to the mock

1. Create the TS file at the mirrored path and copy the props type and selector, keeping names and variants verbatim.
2. Translate `view` into JSX over `tui/` primitives only; take colours from `theme.ts` style names, never Tailwind classes.
3. Translate struct fields into `useState`/`useMemo`, `Component::on` into `useKeys`, and emitted `UiMsg` into `onMsg`.
4. Add a story per named state, wrapped in the providers seeded from `fixtures/sessions.ts`; extend the fake Agent only if a new `Command` needs an answer.

## Exit summary

`components/Exit Summary` shows `views/exit_summary.ts`, what the shell gets after quitting, without its colours (`src/app/remote.rs` prints it; there is no component). With `flush_on_exit` on, `src/app/exit_flush.rs` prints the transcript above it, which is not mocked.

## Screens

Open `screens/Screens` (`components/screens.stories.tsx`) for full layouts, sized by the width and height controls. They fill the height.

## Plan Mode proposals

`Plan Mode/` holds the proposals Plan Mode was designed from, numbered by the topic each one settles. `components/plan_*.tsx`, `views/markdown.tsx` and `fixtures/plan.ts` are not mocks of the Rust (`crates/ui/views/src/plan_review.rs`), whose labels and layout differ; the sample plan describes an invented change.

## Known limitations

- No text wrapping (rows clip).
- Default theme only.
- The ItemCard status badge is not mocked, so tool card `⏺` markers always use `item_card_prefix` (Rust colours them by badge tone).
- Not mocked: Composer History, argument hint, `V` unfold of a clipped command, the note editor, arming a decision, `Reading files...`, Checklist, Agent Rows, a Subagent's view, the Transcript's scroll keys (a story seeds the held row), permissions panel, Composer Pickers and Question Prompt.
- The Transcript takes no keys or mouse: a story seeds its `selection`, which stands for the Mouse Selection and for select mode, in shown rows and one column per character, and draws it with `accent_reversed`, where Rust reverses the text's own colours.
- The Transcript's find is seeded by a story through its `find` prop: it matches within one row, draws the current match with `accent_reversed` and the others with `accent_bold` (Rust reverses their own colours), and never says it is still searching.
- The Mode Line's copy results are seeded by a story through its `copy` prop and do not expire (Rust drops them after 3 s). Its select mode and find hints are drawn by their stories alone.
- Tab, Shift+Tab, Home/End and Ctrl-Up/Down are inert, even though footers mention them.
- The Composer clears its own draft on Enter (Rust's Model clears it after the submit is accepted). Root cannot see the draft, so Esc or Ctrl-C with a draft does not clear it: Ctrl-C arms the Exit Confirmation and a second Ctrl-C logs `quit`, and typing does not disarm it (Rust clears the draft and `ComposerChanged` disarms).
- Detail lines (Timeout, Workspace Root, Shell) are omitted from the Permission Prompt.
- Fonts are not bundled; the grid uses the system monospace font.
- Tailwind layout classes also appear in `tui/` (the primitives); components use none.

# Storybook mock of the TUI

## Problem

- UI behaviour is hard to discuss when the only references are the Rust code and a running TUI.
- Developers and designers need one shared, clickable picture of each component's states and key flows.
- Today the only ways to show a behaviour are reading `src/ui/` or running Miso against a live provider.

## Scope

- **In scope:**
  - A Storybook in `design/storybook/` (React, Vite, bun, Tailwind) that mocks the root layout: Stream Section, Activity Row, Composer, Status Bar, Mode Line, Permission Prompt and the composed root.
  - One story per named state of each component.
  - One interactive root story driven by the keyboard.
  - A README that maps each TS construct to its Rust counterpart.
- **Out of scope:** Composer History, the Composer argument hint, `Reading files...`, the `V` unfold of a clipped command, Checklist, Agent Blocks, inspector, permissions panel, Composer Pickers, Question Prompt, themes other than `default`, text wrapping and Native Scrollback, CI integration, automated story tests, and any change to the Rust code.

## User Stories

- **US-1 (must)** As a developer or designer, I want to see each root-layout component in its named states, so that we can point at one shared picture when discussing UI behaviour.
  - Given `make storybook`, when I open Status Bar, Mode Line, Activity Row, Stream Section, Composer or Permission Prompt, then each named state (for example `Branch with diff`, `Exit Confirmation`, `Error`, `Three tabs`) renders in the default theme on a fixed-width cell grid.
- **US-2 (must)** As a developer, I want to drive the root layout with the keyboard, so that I can show a behaviour rather than describe it.
  - Given the interactive root story, when I type and press Enter, then `UiMsg::SubmitComposer` and `Command::SubmitComposer` appear in the Actions panel and a User Block appears in the Stream Section, followed by `working...` and then an AnswerBlock.
  - Given a call awaiting approval, then the Permission Prompt replaces the Composer. Pressing `1`–`3` or `↑`/`↓` and then Enter emits one `Decide`, and the Composer returns with its draft.
  - Given an idle turn and an empty Composer, when I press Ctrl-C, then the Mode Line reads `Press Ctrl-C again to exit` for 1.5 s, and a second Ctrl-C within that window logs `Interrupt(CtrlC)` and `quit`.
- **US-3 (must)** As a developer, I want to port a mock component to tuirealm by translation, not redesign.
  - Given a mock component, then its file name, props type, Selectors, `UiMsg` variants and theme style names match the Rust counterpart, and the README maps each primitive and hook to its Rust construct.
- **US-4 (must)** As a developer, I want to bring an existing Rust component into Storybook the same way.
  - Given a component in `src/ui/realm/components/` and its props in `src/ui/views/`, when I apply the README mapping in reverse, then I get a mock without inventing new structure.

## Constraints

- No changes under `src/`. The Rust UI is the source of truth; the mock follows it.
- Everything lives in `design/storybook/` with its own `package.json`. bun only; `make storybook` installs and runs it. `node_modules/` and `storybook-static/` are gitignored.
- Use glossary terms from `src/ui/CONTEXT.md` and the Rust identifiers verbatim.
- Default theme only.

## Context

The mock copies today's rendering and props:

| Concern | Existing solution (Rust) | Decision | Current requirement |
|---|---|---|---|
| Colours | `src/ui/theme.rs`: `ThemePalette` → `build_theme` styles (`accent_bold`, `secondary`, `primary_bold`, `user_block_text`, `item_card_prefix`, `*_accent`, `diff_add`/`diff_delete`, `muted`, `subtle`) | reuse: the default palette becomes Tailwind tokens named after the style fields | The mock must look like the TUI |
| Text primitives | ratatui `Line`/`Span`/`Style`, `Layout`, `Block` | new: React primitives with the same names | Components port 1:1 |
| Status Bar | `views/status_bar.rs` `StatusBarProps{model, git}`; `views/footer.rs` `status_bar_line` renders `model  ⎇ branch  (+3,-1)`; `GitSnapshot::{NoBranch, Branch{name, diff?}}` | reuse | Status Bar stories |
| Mode Line | `views/mode_line.rs` `ModeLineProps{mode, exit_armed}`; `mode_line_armed` renders `{mode} mode (shift+tab to cycle)` or `Press Ctrl-C again to exit`; 1.5 s `ExitConfirmation` | reuse | Mode Line and Exit Confirmation stories |
| Activity Row | `views/activity.rs` `ActivityProps`, `Activity`, `text()` (`⠋ working...`, `awaiting tool response`, `interrupted`, `error: …`); spinner frames in `views/thinking_indicator.rs` | reuse | Activity stories |
| Stream Section | `views/projection/render.rs`: User Block `> text`; ItemCard `⏺ Title(summary)` coloured by `ItemKind`, body lines `  - `, `    ... N lines hidden` after 5 rows (10 for shell); thinking card in `thinking_accent`; AnswerBlock `⏺ ` then a `  ` indent | reuse | Stream Section stories |
| Composer | `realm/components/composer.rs`: top `─` rule, `> ` gutter in `accent_bold`, bottom `─` rule (the argument hint and Composer History are cut) | reuse | Composer stories and typing |
| Permission Prompt | `realm/components/prompt.rs` `PromptPanel`: bordered in `accent_bold`, title chip, tab strip (`○ … ✓ !`), body in `primary_bold`, options `> 1. Run once`, two-line keys footer. `permission_prompt.rs`: chip `Approve · owner · 1 of N`, `Command (tabs display as spaces):`, clipped at 12 lines (the `V` unfold is cut), options Run once / Run and always allow (only when rules are offered) / Deny, emits `UiMsg::Decide(id, Decision)` | reuse | Permission Prompt stories and answering |
| UI Store | `store/ui.rs`: `UiState` plus pure `reduce(state, UiAction)` | reuse a subset: `phase`, `awaiting`, `git`, `exit` | Shared facts the layout reads |
| Agent Store | `store/agent.rs`: `AgentStore{root, dispatch(Command) -> bool}`, `AgentLink` | reuse with a fixture Session; `dispatch` logs to Actions | Show what goes to the Agent |
| Screen | `store/screen.rs`: `Screen{base, prompt, keys}`, derived; a prompt band replaces the Composer | reuse: derived, never stored | The prompt replaces the Composer |
| Memo / Same | `component/memo.rs` `Memo<D: Same, T>` | reuse as `useMemo` keyed on props and width | Mirror component shape |
| Local state | component struct fields (scroll, selected tab, draft) | reuse as `useState` | Mirror component shape |

The React ↔ Rust mapping already exists in prose in `docs/ui-architecture.md` §3. This mock uses it from the React side.

## Architecture

Approach: idiomatic React over a shared TUI primitive set. Rendering differs between the two sides, but component shape does not. A component is props plus local state plus selected store values, giving drawn output, and an event gives new state or a `UiMsg`. Components render only the primitives below, so translation is mechanical in both directions.

```
design/storybook/
  package.json  .storybook/{main,preview}.ts  README.md (TS ↔ Rust mapping)
  src/
    tui/        Viewport Column Line Span Panel  useArea  useKeys
    theme.ts    StyleName -> Tailwind classes; default palette as @theme tokens
    store/      agent.tsx (AgentStore)  ui.ts (UiState, UiAction, reduce)  screen.ts (screen)
    views/      props types and view functions: status_bar, mode_line, activity, footer, projection/{block,render}
    components/ status_bar mode_line activity stream_section composer prompt permission_prompt root  (+ *.stories.tsx)
    fixtures/   sessions.ts  fake_agent.ts (scripted fake Agent)
```

**Primitives (`tui/`).** These are the only things a component renders:

| TS | Rust |
|---|---|
| `<Viewport width>`: monospace grid, 1 cell = 1ch | the terminal Viewport |
| `<Column style>`: rows stack, each its own line count | `Layout::vertical` with `Constraint::Length`; `style` is `Paragraph::style` |
| `<NestedArea width>`: a smaller `area` for a Block's inner Rect | the inner `Rect` of a Block |
| `<Line>`, `<Span style="accent_bold">` | `Line`, `Span::styled(.., theme.accent_bold)` |
| `<Panel title style>` | `Block::bordered().title(..).border_style(..)` |
| `useArea()` → `{width, height}`, `<NestedArea>` for a Block's inner area | the `area: Rect` passed to `view` |
| `useKeys(handler, active)` | `Component::on(&Event)` |
| `useState` | component struct field |
| `useMemo` | `Memo` |
| `useAgentStore(sel)` / `useUiStore(sel)` | Selector over `Shared<AgentStore>` / `Shared<UiStore>` |

Tailwind classes appear only inside `theme.ts`, for colour and text modifiers. There is no CSS spacing or flex inside components, so layout stays cell-based.

**Stores.**
- `AgentStoreProvider` holds the fixture `Session` and `dispatch(Command)`.
- `dispatch` logs to the Storybook Actions panel and runs a scripted fake Agent (`fixtures/fake_agent.ts`):
  - `SubmitComposer` → append a User Block, set the turn to `Streaming`, then after about 1 s append an AnswerBlock and return to `Idle`.
  - If the text contains `run`, it adds a pending `ApprovalCall` instead.
  - `ToolApproval` settles the call. `Cancel` sets `Interrupted`.
- `UiStoreProvider` wraps `useReducer(reduce)`. A 250 ms interval dispatches `Phase` for the spinner, and Ctrl-C dispatches `Exit`.

**Screen.**
- `root` derives `screen()` from the stores on every render; it is never stored.
- While a call is waiting, the Permission Prompt takes the Composer's place and has the keys.
- Otherwise the Composer has them.
- The `active` flag passed to `useKeys` mirrors `sync_focus`.

**Components.**
- There is one file per Rust component, with the same name. The generic panel is `prompt.tsx` (`PromptPanel`); `permission_prompt.tsx` builds its tabs.
- Selectors live in the component file, as in Rust.
- Each one selects its props, keeps local state in `useState`, memoises rows in `useMemo`, and returns primitives.
- Outgoing intents are `UiMsg` values with the Rust variant names.
- `root` turns them into `Command`s, mirroring `Model::update`.

**Stories.**
- Component stories wrap the component in providers seeded from a fixture: one story per named state.
- The root story is the interactive one.

## API Design

There is no HTTP API and no events beyond what is listed here. The contracts are TS types that mirror Rust enums as externally tagged unions, the same shape serde uses:

```ts
type StyleName = 'accent_bold' | 'secondary' | 'primary_bold' | 'user_block_text' | 'answer_text'
  | 'item_card_prefix' | 'item_card_body' | 'thinking_accent' | 'shell_accent' | 'search_accent'
  | 'read_accent' | 'edit_accent' | 'permission_accent' | 'error_accent' | 'diff_add' | 'diff_delete'
  | 'muted' | 'subtle';                                   // UiTheme fields
type Key = { code: 'Enter' | 'Esc' | 'Tab' | 'BackTab' | 'Up' | 'Down' | 'Left' | 'Right' | 'Backspace' | { Char: string }; ctrl?: true; shift?: true; alt?: true }; // crossterm KeyEvent
type Decision = { Approve: { note?: string } } | { Remember: { note?: string } } | { Deny: { note?: string } }; // agent::protocol::Decision
type UiMsg = { SubmitComposer: string } | { Decide: [ItemId, Decision] }
  | { Interrupt: 'CtrlC' | 'Esc' };                       // subset of realm/types.rs UiMsg
type Command = { SessionCommand: { session_id: string; command: Command } }
  | { SubmitComposer: { submission_id: string; text: string } }
  | { ToolApproval: { tool_item_id: ItemId; decision: Decision } } | 'Cancel'; // subset of agent::protocol::Command
```

`Interrupt` carries the key that raised it. The Model decides what it means: cancel the turn, clear the Composer, or arm the Exit Confirmation. `SessionCommand` is the wrapper the Model puts around a Command so it reaches the session that owns the prompt; `Decide` becomes `SessionCommand{ToolApproval}` and `Cancel` from a prompt is wrapped the same way.

## Data Model

The fixture types are not persisted:

```ts
type GitSnapshot = 'NoBranch' | { Branch: { name: string; diff?: { insertions: number; deletions: number } } };
type TurnSummary = 'Idle' | 'Streaming' | 'AwaitingToolResponse' | 'Interrupted' | { Error: string };
type ItemKind = 'Thinking' | 'Question' | 'Shell' | 'Search' | 'Read' | 'Write' | 'Edit' | 'Web' | 'Docs' | 'Git' | 'Permission' | 'Error' | 'Unknown'; // views/projection/block.rs
type RenderBlock = { UserBlock: { text: string } }
  | { ItemCard: { kind: ItemKind; title: string; summary?: string; body: string[] } }
  | { AnswerBlock: { text: string } };
type ApprovalCall = { tool_item_id: ItemId; title: string; command: string; offered_rules: string[] };
type Session = { id: string; blocks: RenderBlock[]; turn: TurnSummary; waiting: ApprovalCall[]; model: string; mode: string };
```

`Session` here is a flattened fixture view: the projection blocks plus the facts the selectors need. It is not a port of `agent::Session`.

## Trade-offs

- **Chosen:** idiomatic React over shared primitives. It reads naturally to anyone who knows React, and because components use only the primitives, porting is a translation table.
- **Rejected:**
  - Pure `view(props, width)` and `on(state, key)` functions behind a thin host: portable, but less idiomatic, and rendering doesn't change component shape anyway.
  - Free-form JSX with CSS layout: fast to write, but every port would be a redesign.
- **Limitations:**
  - The fixture Session is flattened, so the mock's selectors are simpler than the Rust ones.
  - No text wrapping beyond truncation, and no scrollback or commit.
  - Default theme only.
  - Nothing enforces parity with Rust beyond matching names and the README mapping, so the mock can drift.

## Open Questions

None blocking.

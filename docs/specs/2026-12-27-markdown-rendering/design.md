# Markdown Rendering

Status: approved. Issue: `miso-3vf5`.

## Context

Miso draws answers and Thoughts as raw text, so `**bold**`, lists, tables, fences and stray `<!-- -->` show literally. Render them as Codex does, in Miso's own themes. Reference: `codex-rs/tui` at `52baeae2e1`.

## Scope

- **In:** headings, emphasis, inline code, lists, quotes, rules, code blocks, links as text, tables, syntax highlighting, text plus HTML copy.
- **Out:** OSC 8 links, math, Mermaid, images, rectangular table selection, `/copy`, streaming holdback, custom syntax themes, user messages, tool output.
- **Scrollback Mode** stays plain: it is frozen (ADR-0024). A Subagent's Transcript opened from it does render Markdown, as it is the same component.

## User stories

1. **Formatted answers (must).** Markdown draws styled in the current theme. A link shows its label and URL. HTML comments are hidden; every other tag shows literally, so `Vec<String>` survives. A link definition that no link uses, such as `[INFO]: started`, shows as typed. Text always wraps to the width of the screen.
2. **Code blocks (must).** Coloured by fence language, fences not shown. An unknown language or an oversized block draws plain. A long line is coloured in full once it ends, up to 512 bytes.
3. **Tables (must).** Columns align and fit the width; when they can't, each row becomes key/value records. A table inside a `markdown` fence is still a table.
4. **Streaming (must).** Text formats as it arrives and nothing is held back. A finished answer looks the same as one reloaded from disk.
5. **Copying (must).** Plain text keeps the words as drawn, list and quote markers, and pipe tables. Unselected header cells stay empty. Omit Markdown formatting delimiters and terminal escapes. Preserve literal asterisks and backslashes, including `value ** 2` in code. HTML keeps the formatting. Code alone copies as plain text only. Over SSH and tmux only the text travels. User messages and tool cards copy as they do today and carry no HTML on their own.
6. **Selection, find and position (must).** They work on the text as drawn. A resize never moves a selection onto other text.
7. **Thoughts (should).** Inline markers and comments go; the `+ Thought: …` line and its colour stay.
8. **Unchanged (must).** User messages, tool cards and Scrollback Mode's main view. `flush_on_exit` prints the formatted transcript.

## Research

| Concern | Existing solution | Decision | Requirement |
|---|---|---|---|
| Parsing | none | new: `pulldown-cmark` | 1 |
| Styled, wrapped text | `projection/logical.rs`: `Text` has one style, `Spans` never wraps | modify | 1 |
| Offsets, find | `transcript/text.rs`, `search.rs` | reuse | 6 |
| Copied text | `Selection::text`, `transcript/selection.rs` | modify | 5 |
| Clipboard | `Clipboard` in `views/src/clipboard.rs`, worker in `app/src/realm/clipboard.rs` | modify: carry text and optional Markdown, render HTML in the worker | 5 |
| Tables, copy, highlighting, HTML | Codex `markdown_render.rs`, `markdown_copy/`, `render/highlight*.rs`, `clipboard_html.rs` | new (ported) | 2, 3, 5 |
| Colours | `theme.rs` | modify | 1, 2 |
| Scrollback rows | `projection/commit.rs` counts plain wrapped rows | reuse | 8 |

## Architecture

Port Codex's algorithms into Miso's line model, as ADR-0024 did for the transcript.

```text
answer text -> sanitize -> markdown::render -> Vec<LogicalLine> -> TextLayout -> draw, find, select
                                                 (+ CopyLine) ------------------> Selection::copied -> text + optional Markdown -> worker -> text + optional HTML
```

**New, in `crates/ui/components/src/markdown/`.** Pure, no IO, each file under 500 lines where possible:

| Module | Job |
|---|---|
| `writer`, `writer/lines` | Parser events to `LogicalLine`s: blocks, nesting, inline styles, comments. A closed `markdown` fence that holds a table draws as Markdown |
| `table`, `table_width` | Column widths, grid or records |
| `highlight` | Code to coloured spans, for blocks of up to 64 KB and 10,000 lines |
| `inline` | A Thought's text without its inline markers and comments |
| `copy`, `copy/table`, `copy/rebuild` | `CopyLine` annotations, and rebuilding text and Markdown from a selection |
| `html` | Rebuilt Markdown to HTML; raw HTML escaped, images reduced to alt text |

**Existing modules that grow:**

| Module (lines) | Gains |
|---|---|
| `projection/logical.rs` (~165) | A styled, wrapping `Content`; a line number; an optional `CopyLine` |
| `projection/commit.rs` (768) | Only a choice of plain or Markdown answers: `turn_blocks` (Transcript) asks for Markdown, `draft_turn` (Scrollback) for plain |
| `transcript/text.rs` (523) | Translate positions between widths by source line number. At a fixed width, `line_of` and `offset_of` remain exact inverses. |
| `transcript/cache.rs` | Owns the highlight cache |
| `theme.rs` (419) | Markdown styles from the existing palette, and a syntax theme name |

No new store state, `UiMsg` or Runtime field.

**Untrusted input.** `sanitize_terminal_text` runs before parsing, as now, and again on parsed text, because an entity such as `&#27;` decodes to an escape character.

**Resizing.** At a fixed width, each drawn line of a table record stays distinct for selection and navigation. Only when translating positions between widths do those lines share a source row number. A held view stays on the same table row. Outside tables, positions keep their exact place. On resize, drop a mouse selection with either end in a table. Keep Select Mode active, move a cursor in a table to the start of its row, and clear the mark if either end was in a table.

**Streaming cost.** An update lays out only the answer's last block; the finished blocks before it, and unchanged turns, are kept. A block is finished once a later top-level block has started, counting whole lines only: a half-typed `2` can still become `2. b` and join the list above it. An answer that defines a link is laid out whole, as a definition can change earlier text. The colour cache keeps finished code blocks, and for the open one keeps the parser state and colours only what is new. So a very long single list or table still costs its whole length on each update.

**Long code lines.** Some grammars take the square of a line's length: a 4,000-byte TypeScript line took about 300 ms on every update. So a line that is still arriving is parsed for its first 120 bytes, and the rest takes the last colour. When it ends, it is parsed whole, once, if it has at most 512 bytes and no run of more than 64 like characters. A longer line stops at 512 bytes and one with such a run at 120, and the next line then starts from the state that line began with, so a cut never colours the lines below. What is parsed depends on the line alone, so a finished answer looks the same as a reloaded one.

**Colours.** Syntax themes bundled with `two-face`: Catppuccin Mocha, Dracula, Gruvbox Dark, Solarized Dark, and `Ansi` for `default`, so it follows the terminal's palette.

## Interfaces

```rust
// components: markdown
pub(crate) fn render(source: &str, theme: &UiTheme, width: u16, code: &mut HighlightCache) -> Vec<LogicalLine>;
pub(crate) fn inline(source: &str) -> String;   // Thoughts

// components: transcript::selection, replacing Selection::text
pub struct Copied { pub text: String, pub markdown: Option<String> }
pub fn copied(&self, cache: &mut TranscriptCache) -> Option<Copied>;

// views: Clipboard
fn copy(&mut self, copied: Copied) -> CopyId;
```

`Selection::copied` rebuilds escaped Markdown from the selected annotations. Selections containing only code or only unannotated lines carry plain text only. The clipboard worker renders any Markdown to HTML before calling `System::set_text` with the text and optional HTML. The native clipboard uses `arboard`'s HTML call with a text alternative. `Route::forward` sends text only.

**Dependencies:** `pulldown-cmark` 0.13 (`html`), `syntect` 5.3 and `two-face` 0.5 with `syntect-fancy`. That is the pure-Rust regex engine; Codex uses Oniguruma, a C library our musl builds would have to compile. Codex is on `pulldown-cmark` 0.10, so the port adjusts for API changes.

**Data model:** no changes to the Session, Session Log, protocol or `miso.toml`.

**Docs:** `crates/ui/CONTEXT.md` (Mouse Selection and Find describe text as drawn), `docs/usage.md` (copying), `NOTICE` (second Codex commit, bundled grammar and theme licences), and a header on each ported file. No new ADR.

## Trade-offs

- **Copying by source range** was rejected: less code, but partial tables and nested lists need special cases Codex has already solved.
- **Bringing Codex's files over whole** was rejected: it adds a second line model, and `markdown_render.rs` is 3,730 lines against our limit of 1,000.
- Markdown syntax consumed by the parser can no longer be found or copied as text. Literal characters remain searchable and copyable.
- A table's columns can shift while it streams.
- The release binary grows by about 5% (33.9 to 35.9 MB on macOS, arm64), mostly grammars and themes.
- Later Codex fixes do not arrive by themselves.

## Verification

- **Rendering:** frame tests for each construct, nested lists and quotes, `Vec<String>`, comments, entity-encoded escapes, wide characters, and every width from 0 to 80.
- **Tables:** grid, shrunk and record layouts; port Codex's width tests.
- **Streaming:** for every prefix of an answer containing prose and two code fences, compare cached and fresh Transcript rows and styles.
- **Copying:** port Codex's list, table, code and quote cases. Assert text and optional Markdown through a fake `Clipboard`, then text and optional HTML through a fake `System`.
- **Resizing:** existing selection and Position tests, plus a table above, around and below the selection.
- **Scrollback:** existing `projection/tests` pass unchanged.
- **Speed:** release build, 2,000-line answer ending in an open 500-line code block; a whole frame must fit 8.3 ms, at the 95th percentile.
- **By hand:** each theme in Fullscreen Mode; paste into a terminal and a rich-text app; repeat inside tmux.
- `make lint` and `make test`.

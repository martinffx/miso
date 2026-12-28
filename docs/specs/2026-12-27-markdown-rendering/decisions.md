# Unattended Decisions

What the unattended run decided where `plan.json` or `design.md` left a gap or was contradicted.

## T2: `Wrap` is exported only to tests

- **Answer:** T2 also edits `crates/ui/components/src/projection.rs`, to drop the test-only condition on the `Wrap` re-export.
- **Why:** `plan.json` does not list the file, but `markdown/` builds wrapping lines and cannot name `Wrap` without it (`projection.rs:18`).
- **Source:** Loop batch 1

## T3: two selection tests typed spaces that Markdown drops

- **Answer:** `soft_wraps_are_not_copied_and_hard_breaks_are` and `the_gutter_and_the_cells_past_a_line_are_its_ends` in `transcript/tests/selection.rs`, a file T3 does not list, spell one space as `&#32;`. Every expected value stays.
- **Why:** CommonMark strips a typed indent and trailing spaces, but not an entity's space, so the drawn text is what it was. Moving the tests to code or a user message would lose the word wrap they check.
- **Source:** Loop batch 1

## T4: `markdown::inline` returns text, not spans

- **Answer:** `inline(source: &str) -> String`, where `design.md` has `inline(source, base: Style) -> Vec<Span<'static>>`. It sits in its own file, `markdown/inline.rs`.
- **Why:** A Thought draws as a card title, which is a `String` in one colour, and User story 7 keeps that colour. Spans would need a second kind of title. The function is private to the crate.
- **Source:** Loop batch 1

## T7: a held place in a table needs the width it was made at

- **Answer:** `Place` in `crates/core/src/view_state.rs`, which `plan.json` lists as reuse only, gains `TableRow { row, character, width }`. At its own width it names the exact line, at another the row's start.
- **Why:** The width could otherwise only hide inside the character count, which ADR-0003 forbids. A place that always names the row's start would stop the wheel from scrolling through a tall record. `Place` is neither saved nor sent, and the UI Store gains no field.
- **Source:** Loop batch 2

## T11: `transcript/tests/resize.rs` also called `Selection::text`

- **Answer:** Its four calls use `Selection::copied`, and `Selection::text` is removed as planned. The expected values stay.
- **Why:** T7 created the file, so `plan.json` could not list it for T11.
- **Source:** Loop batch 3

## T12: the release archive names its licence files one by one

- **Answer:** `.github/workflows/release.yml` also packs `LICENSES-SYNTAXES.md`, the new file with the grammar and theme licences.
- **Why:** `NOTICE` ships in the archive and points to that file, and the licences must reach people who only download the binary. `plan.json` does not list the workflow.
- **Source:** Loop batch 3

## f2: a table cell holds its spans and its runs in one type

- **Answer:** `Cell { spans, runs }` replaces the two index-aligned vectors of a header and of each row.
- **Why:** ADR-0003 asks for one type where fields must agree. The header was resized without its runs, and a default hid that.
- **Source:** Finish review round 1

## f4, f5, f6: three duplicates of what another module already does

- **Answer:** `escape` is private, and its ten cases are asserted through the copied Markdown. `table_width.rs` uses `joined` and `push_merged` of `projection/logical.rs`. One `delimiter_row` writes a pipe table's alignments.
- **Why:** The rules name one home for a decision and tests at a module's interface. Behaviour is unchanged.
- **Source:** Finish review round 1

## f3: the ported table width tests go through the module's interface

- **Answer:** They call `metrics` and `column_widths` only, so `Kind`, `Metrics`' fields, `preferred_floor` and `shrink_columns` are private.
- **Why:** The user chose it. The restated tests caught 12 of 13 mutations of the algorithm, the ported ones 9.
- **Source:** the user, 2026-12-27

## f1: a long code line is coloured whole once it ends

- **Answer:** While a line arrives, its first 120 bytes are parsed and the rest takes the last colour. When it ends, it is parsed whole, once, up to 512 bytes. A longer line stops at 512 bytes, and one with a run of more than 64 like characters at 120. The next line then starts from the state that line began with. A block may hold 64 KB instead of 512 KB. Text always wraps to the screen.
- **Why:** Some grammars take the square of a line's length, so one update took up to 328 ms. The user first chose pieces of 120 bytes. Review round 2 showed that a cut inside a string gives wrong colours to the lines below in TypeScript, JSON, C# and YAML, so the user chose this instead. Of 2,880 windows of real code, 2 had a later line wrong, against 36 for pieces.
- **Known costs:** The rest of a line over 120 bytes has one colour until the line ends. A line that is not parsed to its end but opens a brace, tag or comment can leave wrong colours below it: one over 512 bytes, one with a long run, or the last of an unclosed fence. The update that ends a line took at most 17 ms on realistic lines and 48 ms on artificial ones, once per line, so a hostile 64 KB block that arrives at once can take seconds.
- **Source:** the user, 2026-12-28

## Review round 2: a mark joins the letter before it, whatever its style

- **Answer:** `push_merged` puts the combining marks that lead a text on the span before it.
- **Why:** ratatui draws nothing of no width that starts a span, so accents and Thai or Hindi vowel signs vanished where the colour changed.
- **Known limit:** A table cell or label that itself starts with a mark still loses it.
- **Source:** Finish review round 2

## f15: a link definition that no link uses is drawn as typed

- **Answer:** `render` escapes the `[` of each unused definition before it draws. A bare `[label]` at the start of a line, after any list or quote markers, with a colon right after it is not a use, so `[INFO]: listening on port 80` below `[INFO]: started` leaves both as typed.
- **Why:** The user chose it, so that a line such as `[INFO]: started` does not vanish from an answer. Codex hides them.
- **Known limits:** The parser reports only the first definition of a label. A repeat stays hidden when the label is in use, or after eight repeats with blank lines between them.
  A line right below an escaped definition reads as if it followed a paragraph, so `---` there makes
  the definition a heading. A used definition indented four or more spaces below another becomes
  code when any definition is unused. While a bare `[INFO]` arrives below an `[INFO]: …` line it is a
  link, so the line above hides until the colon follows.
- **Source:** the user, 2026-12-27

## Follow-up pass

Fixed: `markdown` fences are read by the parser instead of a scanner of our own (f16, f20); sparse rows stay in their table (f7); a resize clears a mark in a table (f9); one table cell copied with other text gains no backslash (f11); the docs say that tmux can replace the HTML (f14); `jsx` has colours (f18); less repeated or dead code (f19, f21, f23 to f27).

Left as they are:

- **f8, hostile tables drawn as records are large, and f17, nesting has no depth limit:** Only hostile answers reach them, and a limit would add rules that real answers never use.
- **f10, a held view inside a wrapped table row moves within that row while the table streams:** It stays on its row, as designed.
- **f12 and f13, two rare nested lists rebuild to slightly different HTML:** The plain text is right.
- **A `markdown` fence that holds a fence of the same length ends at the inner one:** The parser follows CommonMark, so the text after it can draw as code.
- **A list of links written `- [docs]: some words` draws as typed:** It cannot be told from a log line.
- **Source:** Finish follow-up pass

## 120 fps

- **An answer is laid out whole only when the parser finds a link definition in it, not whenever it holds `]:`:** Code such as `x[1]:` is common and would lose the reuse. An unfinished definition is always in the part that is drawn again.
- **A resize may take two frames:** It lays the whole answer out again, 8.4 ms for 2,000 lines.
- **Tool cards are not kept between updates:** A turn with 100 finished cards fits the budget without it.
- **Codex's fast path for an open code fence is left out:** An open 64 KB block fits without it.
- **Source:** measured on `feat/120fps`

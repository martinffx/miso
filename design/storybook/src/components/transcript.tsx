// crates/ui/views/src/transcript.rs: main's Transcript in Fullscreen Mode, the startup banner first,
// with the follow control (crates/ui/components/src/transcript/follow_control.rs) on the row under it, the
// Mouse Selection (transcript/mouse_selection.rs), select mode (transcript/select_mode.rs) and find
// (transcript/find.rs), whose query takes the control's row.
import { useMemo, useRef } from 'react';
import { banner } from '../fixtures/sessions';
import { useAgentStore } from '../store/agent';
import { useUiStore } from '../store/ui';
import { Line, Span, type StyledSpan } from '../tui/text';
import { Fill, useArea } from '../tui/viewport';
import type { StyleName } from '../theme';
import type { RenderBlock } from '../views/projection/block';
import { renderBlocksToLines } from '../views/projection/render';

export type FollowControl = 'Following' | 'BackToBottom' | 'NewActivity';

/** `FollowControl::line`. */
const words: Record<FollowControl, string> = {
  Following: '',
  BackToBottom: '↓ Back to bottom',
  NewActivity: 'New activity',
};

/** A cell of a shown row. */
export type Cell = { row: number; column: number };

export type TranscriptProps = {
  /** Seeds what the view showed when it was held (stories): other blocks now are new activity. */
  initialHeldSince?: RenderBlock[];
  /**
   * A selection from one shown cell to another (stories): the mock takes no mouse and no keys.
   * Select mode's cursor with nothing marked is a selection of the one cell under it.
   */
  selection?: { from: Cell; to: Cell };
  /**
   * Find (stories): its query, and which match is the current one, from 1 for the oldest. The mock
   * matches within a row alone, and takes no keys.
   */
  find?: { query: string; current: number };
};

/** The cells before a row's text, which are never selected. */
const GUTTER = 2;

/** The row with the cells from `start` up to `end` drawn in `style`. One character is one cell here. */
function restyle(spans: StyledSpan[], start: number, end: number, style: StyleName): StyledSpan[] {
  let at = 0;
  return spans.flatMap((span) => {
    const left = at;
    at += span.text.length;
    const cut = (column: number) => Math.min(Math.max(column - left, 0), span.text.length);
    return [
      { ...span, text: span.text.slice(0, cut(start)) },
      { text: span.text.slice(cut(start), cut(end)), style },
      { ...span, text: span.text.slice(cut(Math.max(start, end))) },
    ].filter((part) => part.text !== '');
  });
}

const textOf = (spans: StyledSpan[]) => spans.map((span) => span.text).join('');

/** The row with what `selection` takes of it highlighted. */
function highlight(spans: StyledSpan[], row: number, { from, to }: { from: Cell; to: Cell }): StyledSpan[] {
  if (row < from.row || row > to.row) return spans;
  const text = textOf(spans).trimEnd();
  const start = Math.max(GUTTER, row === from.row ? from.column : 0);
  const end = row === to.row ? Math.min(to.column, text.length) : text.length;
  return restyle(spans, start, end, 'accent_reversed');
}

/** Every match of `query`, ignoring case, oldest first. */
function matches(lines: StyledSpan[][], query: string): { row: number; start: number }[] {
  const needle = query.toLowerCase();
  if (needle === '') return [];
  return lines.flatMap((spans, row) => {
    const text = textOf(spans).toLowerCase();
    const found = [];
    for (let at = text.indexOf(needle); at >= 0; at = text.indexOf(needle, at + needle.length)) {
      found.push({ row, start: at });
    }
    return found;
  });
}

/** `Find::draw`: the label on a row of 30 cells or more, the query and its cursor, the count at the right. */
function FindRow({ query, count, width }: { query: string; count: string; width: number }) {
  const label = width >= 30 ? 'Find: ' : '';
  const room = Math.max(0, width - label.length - count.length - 2);
  const shown = query.slice(Math.max(0, query.length - room));
  return (
    <Line>
      <Span style="secondary">{label}</Span>
      <Span style="primary_bold">{shown}</Span>
      <Span style="accent_reversed"> </Span>
      <Span style="secondary">
        {' '.repeat(Math.max(0, width - label.length - shown.length - 1 - count.length)) + count}
      </Span>
    </Line>
  );
}

export function Transcript({ initialHeldSince, selection, find }: TranscriptProps) {
  const blocks = useAgentStore((session) => session.blocks);
  const position = useUiStore((ui) => ui.transcript);
  const { width } = useArea();
  const lines = useMemo(
    () => [
      ...banner.map((text) => [{ text, style: undefined }]),
      ...renderBlocksToLines(blocks, width),
    ],
    [blocks, width],
  );

  const heldSince = useRef<RenderBlock[] | null>(initialHeldSince ?? null);
  if (position === 'Latest') heldSince.current = null;
  else heldSince.current ??= blocks;
  const control: FollowControl =
    position === 'Latest' ? 'Following' : heldSince.current === blocks ? 'BackToBottom' : 'NewActivity';
  // The mock's Position is the index of the top row; Rust's names a place in the text.
  const top = position === 'Latest' ? 0 : position.Reading;
  const shown = lines.slice(top) as StyledSpan[][];
  const found = find ? matches(lines as StyledSpan[][], find.query) : [];
  const paint = (spans: StyledSpan[], row: number) => {
    if (selection) return highlight(spans, row, selection);
    return found.reduce(
      (painted, match, index) =>
        match.row === top + row
          ? restyle(
              painted,
              match.start,
              match.start + find!.query.length,
              index + 1 === find!.current ? 'accent_reversed' : 'accent_bold',
            )
          : painted,
      spans,
    );
  };

  return (
    <>
      <Fill follow={position === 'Latest'}>
        {shown.map((spans, i) => (
          <Line key={i}>
            {paint(spans, i).map((span, j) => (
              <Span key={j} style={span.style}>
                {span.text}
              </Span>
            ))}
          </Line>
        ))}
      </Fill>
      {find ? (
        <FindRow
          query={find.query}
          width={width}
          count={find.query === '' ? '' : found.length === 0 ? 'no matches' : `${find.current}/${found.length}`}
        />
      ) : (
        <Line>
          {control !== 'Following' && (
            <Span style="accent_bold">
              {' '.repeat(Math.max(0, Math.floor((width - words[control].length) / 2))) + words[control]}
            </Span>
          )}
        </Line>
      )}
    </>
  );
}

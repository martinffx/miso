// src/ui/realm/components/transcript.rs: main's Transcript in Fullscreen Mode, the startup banner first,
// with the follow control (src/ui/views/transcript/follow_control.rs) on the row under it, and the
// Mouse Selection (transcript/mouse_selection.rs) and select mode (transcript/select_mode.rs).
import { useMemo, useRef } from 'react';
import { banner } from '../fixtures/sessions';
import { useAgentStore } from '../store/agent';
import { useUiStore } from '../store/ui';
import { Line, Span, type StyledSpan } from '../tui/text';
import { Fill, useArea } from '../tui/viewport';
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
};

/** The cells before a row's text, which are never selected. */
const GUTTER = 2;

/** The row with what `selection` takes of it highlighted. One character is one cell here. */
function highlight(spans: StyledSpan[], row: number, { from, to }: { from: Cell; to: Cell }): StyledSpan[] {
  if (row < from.row || row > to.row) return spans;
  const text = spans.map((span) => span.text).join('').trimEnd();
  const start = Math.max(GUTTER, row === from.row ? from.column : 0);
  const end = row === to.row ? Math.min(to.column, text.length) : text.length;
  let at = 0;
  return spans.flatMap((span) => {
    const left = at;
    at += span.text.length;
    const cut = (column: number) => Math.min(Math.max(column - left, 0), span.text.length);
    return [
      { ...span, text: span.text.slice(0, cut(start)) },
      { text: span.text.slice(cut(start), cut(end)), style: 'accent_reversed' as const },
      { ...span, text: span.text.slice(cut(Math.max(start, end))) },
    ].filter((part) => part.text !== '');
  });
}

export function Transcript({ initialHeldSince, selection }: TranscriptProps) {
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
  const shown = position === 'Latest' ? lines : lines.slice(position.Reading);

  return (
    <>
      <Fill follow={position === 'Latest'}>
        {shown.map((spans, i) => (
          <Line key={i}>
            {(selection ? highlight(spans as StyledSpan[], i, selection) : spans).map((span, j) => (
              <Span key={j} style={span.style}>
                {span.text}
              </Span>
            ))}
          </Line>
        ))}
      </Fill>
      <Line>
        {control !== 'Following' && (
          <Span style="accent_bold">
            {' '.repeat(Math.max(0, Math.floor((width - words[control].length) / 2))) + words[control]}
          </Span>
        )}
      </Line>
    </>
  );
}

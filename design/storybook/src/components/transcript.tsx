// src/ui/realm/components/transcript.rs: main's Transcript in Fullscreen Mode, the startup banner first,
// with the follow control (src/ui/views/transcript/follow_control.rs) on the row under it.
import { useMemo, useRef } from 'react';
import { banner } from '../fixtures/sessions';
import { useAgentStore } from '../store/agent';
import { useUiStore } from '../store/ui';
import { Line, Span } from '../tui/text';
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

export type TranscriptProps = {
  /** Seeds what the view showed when it was held (stories): other blocks now are new activity. */
  initialHeldSince?: RenderBlock[];
};

export function Transcript({ initialHeldSince }: TranscriptProps) {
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
            {spans.map((span, j) => (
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

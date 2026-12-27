// crates/ui/app/src/realm/stream_section/view.rs (struct `Stream`): the projected Session blocks as lines,
// drawn over a `primary_bold` base style as `Paragraph::style` does.
import { useMemo } from 'react';
import { useAgentStore } from '../store/agent';
import { Column } from '../tui/column';
import { Line, Span } from '../tui/text';
import { useArea } from '../tui/viewport';
import { renderBlocksToLines } from '../views/projection/render';

export function StreamSection() {
  const blocks = useAgentStore((session) => session.blocks);
  const { width } = useArea();
  const lines = useMemo(() => renderBlocksToLines(blocks, width), [blocks, width]);
  return (
    <Column style="primary_bold">
      {lines.map((spans, i) => (
        <Line key={i}>
          {spans.map((span, j) => (
            <Span key={j} style={span.style}>
              {span.text}
            </Span>
          ))}
        </Line>
      ))}
    </Column>
  );
}

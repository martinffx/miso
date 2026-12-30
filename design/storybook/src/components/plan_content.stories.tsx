import type { Meta, StoryObj } from '@storybook/react-vite';
import { clearPlan, densePlan } from '../fixtures/plan';
import { Line, Span } from '../tui/text';
import { useArea, Viewport } from '../tui/viewport';
import { markdownRows } from '../views/markdown';
import { Caption } from './plan_story';

function Plan({ markdown }: { markdown: string }) {
  const { width } = useArea();
  return markdownRows(markdown, width).map((row, i) => (
    <Line key={i}>
      {row.map((span, j) => (
        <Span key={j} style={span.style}>
          {span.text}
        </Span>
      ))}
    </Line>
  ));
}

type Args = { width: number };
const meta: Meta<Args> = { title: 'Plan Mode/3 The plan itself', args: { width: 76 } };
export default meta;
type Story = StoryObj<Args>;

/** The same invented change, written in today's style and in the proposed one. */
export const SideBySide: Story = {
  name: 'Side by side',
  render: ({ width }) => (
    <div style={{ display: 'flex', gap: 32, alignItems: 'flex-start' }}>
      <div>
        <Caption>Style of the plan Miso saved today</Caption>
        <Viewport width={width}>
          <Plan markdown={densePlan} />
        </Viewport>
      </div>
      <div>
        <Caption>Proposed: summary and decisions first</Caption>
        <Viewport width={width}>
          <Plan markdown={clearPlan} />
        </Viewport>
      </div>
    </div>
  ),
};

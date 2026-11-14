import type { Meta, StoryObj } from '@storybook/react-vite';
import { Column } from './column';
import { Panel } from './panel';
import { Line, Span } from './text';
import { Viewport } from './viewport';

const meta: Meta<typeof Viewport> = {
  title: 'tui/Primitives',
  component: Viewport,
  args: { width: 80 },
};
export default meta;

export const Basic: StoryObj<typeof Viewport> = {
  render: ({ width }) => (
    <Viewport width={width}>
      <Column>
        <Line>
          <Span style="accent_bold">{'> '}</Span>
          <Span style="user_block_text">hello</Span>
        </Line>
        <Line>
          <Span style="item_card_prefix">{'⏺ '}</Span>
          <Span style="shell_accent">Shell</Span>
          <Span style="muted">(ls)</Span>
        </Line>
        <Panel title=" Approve · 1 of 1 " style="accent_bold">
          <Line>
            <Span style="primary_bold">{'> 1. Run once'}</Span>
          </Line>
          <Line>
            <Span style="secondary">{'⎇ main  ○ ✓ ⠋ ─'}</Span>
          </Line>
        </Panel>
      </Column>
    </Viewport>
  ),
};

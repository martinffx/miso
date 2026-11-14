import { action } from 'storybook/actions';
import type { Meta, StoryObj } from '@storybook/react-vite';
import { Viewport } from '../tui/viewport';
import { Composer } from './composer';

type Args = { hidden: boolean; initialDraft: string };

const meta: Meta<Args> = {
  title: 'components/Composer',
  args: { hidden: false, initialDraft: '' },
  render: ({ hidden, initialDraft }) => (
    <Viewport width={60}>
      <Composer hidden={hidden} initialDraft={initialDraft} onMsg={action('UiMsg')} />
    </Viewport>
  ),
};
export default meta;

type Story = StoryObj<Args>;

export const Empty: Story = {};
export const Draft: Story = { args: { initialDraft: 'explain the stream section' } };
/** Shift/Ctrl/Alt+Enter adds a line. Toggle `hidden` to check the draft survives. */
export const MultiLine: Story = { name: 'Multi-line', args: { initialDraft: 'first line\nsecond line\nthird line' } };

import { action } from 'storybook/actions';
import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions, type ApprovalCall } from '../fixtures/sessions';
import { Viewport } from '../tui/viewport';
import { PermissionPrompt } from './permission_prompt';

type Args = { calls: ApprovalCall[]; active: boolean };

const meta: Meta<Args> = {
  title: 'components/Permission Prompt',
  args: { calls: sessions.oneWaiting.waiting, active: true },
  render: ({ calls, active }) => (
    <Viewport width={80}>
      <PermissionPrompt calls={calls} active={active} onMsg={action('UiMsg')} />
    </Viewport>
  ),
};
export default meta;

type Story = StoryObj<Args>;

const [build, test, clippy] = sessions.threeWaiting.waiting;

/** Two options: the call offers no rules. */
export const OneCall: Story = {
  name: 'One call',
  args: { calls: [{ ...clippy, tool_item_id: 'one-call', command: 'cargo clippy --all-targets' }] },
};
/** Three options: Run once, Run and always allow, Deny. */
export const OffersRules: Story = { name: 'Offers rules' };
/** Left/Right switch tabs; the third call offers no rules. */
export const ThreeTabs: Story = { name: 'Three tabs', args: { calls: [build, test, clippy] } };
/** A command over 12 lines is clipped, with the note shown statically. */
export const LongCommand: Story = {
  name: 'Long command (clipped)',
  args: {
    calls: [
      {
        ...test,
        command: Array.from({ length: 16 }, (_, i) => `echo "step ${i + 1}"`).join('\n'),
      },
    ],
  },
};

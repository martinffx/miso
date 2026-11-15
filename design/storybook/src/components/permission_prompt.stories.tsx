import { action } from 'storybook/actions';
import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions, type ApprovalCall } from '../fixtures/sessions';
import { Viewport } from '../tui/viewport';
import { PermissionPrompt } from './permission_prompt';

type Args = { calls: ApprovalCall[]; active: boolean; owner?: string; waiting?: number };

const meta: Meta<Args> = {
  title: 'components/Permission Prompt',
  args: { calls: sessions.oneWaiting.waiting, active: true },
  render: ({ calls, active, owner, waiting }) => (
    <Viewport width={80}>
      <PermissionPrompt calls={calls} active={active} owner={owner} waiting={waiting} onMsg={action('UiMsg')} />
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
/** A Subagent Run's call, with a second session waiting behind it. */
export const Subagent: Story = { name: 'Subagent Run', args: { owner: 'reviewer', waiting: 2 } };
/** A literal tab in the command: the note says it is drawn as spaces. */
export const TabInCommand: Story = {
  name: 'Tab in command',
  args: { calls: [{ ...clippy, tool_item_id: 'tab-call', command: "printf 'a\tb'" }] },
};
/** Tab opens a note under the highlighted option (press Tab in the story). */
export const NoteHint: Story = { name: 'Note (press Tab)' };

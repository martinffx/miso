import type { Meta, StoryObj } from '@storybook/react-vite';
import { AUTO_APPROVAL_CHOICES } from './plan_review';
import { ReviewFrame, type ReviewArgs } from './plan_story';

const meta: Meta<ReviewArgs> = {
  title: 'Plan Mode/5 Build choices',
  args: { width: 100, height: 30 },
  argTypes: { width: { control: 'number' }, height: { control: 'number' } },
  render: (args) => <ReviewFrame {...args} />,
};
export default meta;
type Story = StoryObj<ReviewArgs>;

export const Build: Story = { name: 'Auto approval' };
export const ClearContext: Story = { name: 'Clear context', args: { initialHighlight: 1 } };
export const TellMiso: Story = { name: 'Tell Miso what to change', args: { initialHighlight: 2 } };
export const Typed: Story = {
  name: 'Tell Miso, with text',
  args: { initialHighlight: 2, initialFeedback: 'Preview in /config too, and say what happens if the theme file is broken.' },
};

/** No decision model is set, so Auto Approval cannot run. A: the choices say what happens instead. */
export const UnavailableRelabelled: Story = {
  name: 'No auto approval, A: relabelled (recommended)',
  args: {
    choices: [
      { label: 'Yes, and ask before commands', context: 'Keep' },
      { label: 'Yes, clear context and ask before commands', context: 'Clear' },
    ],
  },
};
/** B: the choices stay but cannot be picked, so you cannot build until you set a decision model. */
export const UnavailableDisabled: Story = {
  name: 'No auto approval, B: disabled',
  args: {
    initialHighlight: 2,
    choices: AUTO_APPROVAL_CHOICES.map((choice) => ({ ...choice, disabled: 'Needs a decision model. Set one in /config.' })),
  },
};

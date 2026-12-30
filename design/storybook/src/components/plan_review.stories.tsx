import type { Meta, StoryObj } from '@storybook/react-vite';
import { clearPlan, PLAN_PATH } from '../fixtures/plan';
import { Viewport } from '../tui/viewport';
import { wrapWords } from '../views/text';
import { ReviewFrame, type ReviewArgs } from './plan_story';
import { PromptPanel } from './prompt';

const meta: Meta<ReviewArgs> = {
  title: 'Plan Mode/4 Review layout',
  args: { width: 100, height: 30 },
  argTypes: { width: { control: 'number' }, height: { control: 'number' } },
  render: (args) => <ReviewFrame {...args} />,
};
export default meta;
type Story = StoryObj<ReviewArgs>;

/** How it opens: the plan covers the whole terminal and the choices stay at the bottom. */
export const Top: Story = { name: 'Opens at the top' };
export const Middle: Story = { name: 'Scrolled to the middle', args: { initialScroll: 15 } };
export const End: Story = { name: 'Scrolled to the end', args: { initialScroll: Infinity } };
export const Tall: Story = { name: 'Tall terminal', args: { height: 60 } };
export const Narrow: Story = { name: 'Narrow terminal', args: { width: 60 } };

/** What Miso draws now: raw Markdown in a muted panel. */
export const Today: Story = {
  name: 'Today, for comparison',
  render: ({ width, height }) => {
    const text = clearPlan.split('\n').flatMap((line) => wrapWords(line, width - 7));
    return (
      <Viewport width={width} height={height}>
        <PromptPanel
          chip="Review plan"
          tabs={[
            {
              key: 'plan',
              label: 'Plan',
              state: 'Open',
              body: [
                { tone: 'Strong', text: PLAN_PATH },
                ...text.slice(0, height - 13).map((row) => ({ tone: 'Muted' as const, text: row })),
              ],
              options: [{ label: 'Build here' }, { label: 'Build with clean context' }, { label: 'Send feedback' }],
            },
          ]}
          selected={0}
          highlight={0}
        />
      </Viewport>
    );
  },
};

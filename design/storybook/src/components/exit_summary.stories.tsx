import type { Meta, StoryObj } from '@storybook/react-vite';
import { Line } from '../tui/text';
import { Viewport } from '../tui/viewport';
import { lines, type SessionUsage } from '../views/exit_summary';

/** What the shell shows after quitting Fullscreen Mode: `app/remote.rs` prints these lines. */
const meta: Meta = { title: 'components/Exit Summary' };
export default meta;

const story = (usage: SessionUsage): StoryObj => ({
  render: () => (
    <Viewport width={80}>
      {lines({ id: '123e4567-e89b-12d3-a456-426614174000', usage }).map((line, i) => (
        <Line key={i}>{line}</Line>
      ))}
    </Viewport>
  ),
});

export const WithUsage = story({
  tokens: { input: 27_500, cached: 45_500, output: 200 },
  cost: 420_000,
  cost_incomplete: false,
});

export const WithoutUsage = story({
  tokens: { input: 0, cached: 0, output: 0 },
  cost: 0,
  cost_incomplete: false,
});

import type { Meta, StoryObj } from '@storybook/react-vite';
import { Line } from '../tui/text';
import { Viewport } from '../tui/viewport';
import { header, lines, type Amounts, type SessionUsage } from '../views/exit_summary';

/** What the shell shows after quitting Fullscreen Mode: `app/remote.rs` prints these lines. */
const meta: Meta = { title: 'components/Exit Summary' };
export default meta;

const banner = header({
  version: '1.0.0',
  provider: 'opencode-go',
  model: 'deepseek-v4.1-flash',
  cwd: '/Users/me/code/miso',
  theme: 'catppuccin',
  sandbox: 'sandbox: seatbelt (on)',
});

const story = (usage: SessionUsage): StoryObj => ({
  render: () => (
    <Viewport width={80}>
      {lines(banner, { id: '123e4567-e89b-12d3-a456-426614174000', usage }).map((line, i) => (
        <Line key={i}>{line}</Line>
      ))}
    </Viewport>
  ),
});

const used = (input: number, cached: number, output: number, cost: number): Amounts => ({
  tokens: { input, cached, output },
  cost,
  cost_incomplete: false,
});

const flash = { model: 'opencode-go/deepseek-v4.1-flash', ...used(53_100, 34_500, 797, 9_000) };
const gpt = { model: 'openai/gpt-5', ...used(12_000, 8_000, 1_200, 30_000) };

export const OneModel = story({ ...used(53_100, 34_500, 797, 9_000), by_model: [flash] });

export const SeveralModels = story({ ...used(65_100, 42_500, 1_997, 39_000), by_model: [flash, gpt] });

/** A Session with usage from before it was kept by model. */
export const Unattributed = story({ ...used(80_500, 88_000, 1_400, 450_000), by_model: [flash] });

export const WithoutUsage = story({ ...used(0, 0, 0, 0), by_model: [] });

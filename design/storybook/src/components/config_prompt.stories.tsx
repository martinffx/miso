import type { Meta, StoryObj } from '@storybook/react-vite';
import { Viewport } from '../tui/viewport';
import { PromptPanel, type PromptTab } from './prompt';

// Static drawings of the shared panel as the Config Prompt fills it (src/ui/realm/components/config_prompt.rs):
// one tab per setting, its values as options; Enter saves the highlighted value. Keys are not modelled here.

type Key = 'theme' | 'model' | 'mode' | 'effort' | 'log_level' | 'max_agents';

const saved = (value: string, restart = false) => [
  { tone: 'Muted' as const, text: `Saved: ${value}${restart ? '. Applies on restart.' : ''}` },
];
const values = (...labels: string[]) => labels.map((label) => ({ label }));

const theme: PromptTab<Key> = {
  key: 'theme',
  label: 'Theme',
  state: 'Open',
  body: saved('catppuccin'),
  options: values('default', 'catppuccin', 'dracula', 'gruvbox', 'solarized'),
};
const model: PromptTab<Key> = {
  key: 'model',
  label: 'Model',
  state: 'Open',
  body: saved('openai/gpt-6.1-sol'),
  options: values('openai/gpt-6.1-sol', 'openai/gpt-5.5', 'openrouter/anthropic/claude-opus-5-5'),
};
const mode: PromptTab<Key> = { key: 'mode', label: 'Mode', state: 'Open', body: saved('code'), options: values('code', 'plan') };
const effort: PromptTab<Key> = {
  key: 'effort',
  label: 'Effort',
  state: 'Open',
  body: saved('default'),
  options: values('default', 'low', 'medium', 'high'),
};
const logLevel: PromptTab<Key> = {
  key: 'log_level',
  label: 'Log level',
  state: 'Open',
  body: saved('info', true),
  options: values('error', 'warn', 'info', 'debug', 'trace'),
};
const maxAgents: PromptTab<Key> = {
  key: 'max_agents',
  label: 'Max agents',
  state: 'Open',
  body: saved('4', true),
  options: values('1', '2', '3', '4', '5', '6', '7', '8'),
};

const tabs = [theme, model, mode, effort, logLevel, maxAgents];

type Args = { tabs: PromptTab<Key>[]; selected: number; highlight: number };

const meta: Meta<Args> = {
  title: 'components/Config Prompt',
  args: { tabs, selected: 0, highlight: 1 },
  render: (args) => (
    <Viewport width={80}>
      <PromptPanel chip="Config" {...args} />
    </Viewport>
  ),
};
export default meta;

type Story = StoryObj<Args>;

/** /config opens on Theme with the saved value highlighted. */
export const Theme: Story = { name: 'Theme' };

/** A restart-only setting: the body says so; values are numbered for 1–8 shortcuts. */
export const MaxAgents: Story = { name: 'Max agents', args: { selected: 5, highlight: 3 } };

/** An env var sets it: the banner says which, and there is nothing to choose. */
export const Locked: Story = {
  name: 'Locked by env',
  args: {
    tabs: [{ ...theme, banner: 'Set by MISO_THEME = dracula', body: saved('catppuccin'), options: [] }, ...tabs.slice(1)],
    highlight: 0,
  },
};

/** The save failed: the banner carries the error; the value still applied to this session. */
export const SaveFailed: Story = {
  name: 'Save failed',
  args: {
    tabs: [
      theme,
      model,
      mode,
      { ...effort, banner: 'Not saved: Failed to write config file ~/.config/miso/miso.toml: Permission denied' },
      logLevel,
      maxAgents,
    ],
    selected: 3,
    highlight: 3,
  },
};

/** Two settings saved this time: their tabs are marked answered in the strip. */
export const Saved: Story = {
  name: 'Saved settings',
  args: {
    tabs: [{ ...theme, state: 'Answered', body: saved('dracula') }, model, mode, { ...effort, state: 'Answered', body: saved('high') }, logLevel, maxAgents],
    selected: 1,
    highlight: 0,
  },
};

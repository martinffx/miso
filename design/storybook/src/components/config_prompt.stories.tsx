import type { Meta, StoryObj } from '@storybook/react-vite';
import { Viewport } from '../tui/viewport';
import { PromptPanel, type PromptOption, type PromptTab } from './prompt';

// Static drawings of the shared panel as the Config Prompt fills it (src/ui/realm/components/config_prompt.rs).
// Four tabs, each a form over miso.toml: one option row per field as `field: value`.
// Enter on a list field shows its values; Enter on a number field opens the inline editor; Esc goes back.
// Keys are not modelled here.

type Key = 'general' | 'model' | 'permissions' | 'tools';

const RESTART = 'Applies on restart.';
const field = (name: string, value: string, description?: string): PromptOption => ({
  label: `${name}: ${value}`,
  description,
});
const values = (...labels: string[]) => labels.map((label) => ({ label }));
const tab = (key: Key, label: string, options: PromptOption[], extra: Partial<PromptTab<Key>> = {}): PromptTab<Key> => ({
  key,
  label,
  state: 'Open',
  body: [],
  options,
  ...extra,
});

// --- the four forms ---------------------------------------------------------------------------

const general = tab('general', 'General', [
  field('theme', 'catppuccin'),
  field('max agents', '4', RESTART),
  field('log level', 'info', RESTART),
  field('git timeout', '2000 ms', 'How long an @path waits for git before reading the file as is.'),
  field('fullscreen', 'off', 'Applies the next time miso starts.'),
  field('flush on exit', 'off', 'Applies at quit, in fullscreen.'),
]);

const model = tab('model', 'Model', [
  field('provider', 'openai'),
  field('model', 'gpt-6.1-sol'),
  field('effort', 'default'),
  field('mode', 'code'),
]);

const permissions = tab(
  'permissions',
  'Permissions',
  [
    field('shell', 'git status', 'Runs without asking.'),
    field('shell', 'cargo test *'),
    field('shell', 'make lint'),
    { label: '+ Add a shell rule…' },
    field('read root', '~/code/shared'),
    { label: '+ Add a read root…' },
  ],
  { body: [{ tone: 'Muted', text: 'Rules saved in miso.toml. Session rules live in /permissions.' }] },
);

const limits: [string, [string, string][]][] = [
  ['Read', [['read_source_bytes', '10485760'], ['read_output_bytes', '51200'], ['read_lines', '2000'], ['read_line_chars', '2000']]],
  ['Edit', [['edit_source_bytes', '10485760'], ['edit_result_bytes', '10485760'], ['write_content_bytes', '1048576']]],
  [
    'Shell',
    [
      ['shell_command_bytes', '4096'],
      ['shell_default_timeout_ms', '120000'],
      ['shell_max_timeout_ms', '600000'],
      ['shell_drain_timeout_ms', '2000'],
      ['shell_output_bytes', '4096'],
      ['shell_live_output_bytes', '2048'],
      ['shell_live_output_lines', '10'],
    ],
  ],
  ['Calls', [['arguments_bytes', '1048576'], ['calls_per_turn', '32'], ['concurrent_tools', '128']]],
  [
    'Other',
    [
      ['skill_source_bytes', '51200'],
      ['materialization_output_bytes', '262144'],
      ['progress_queue_capacity', '16'],
      ['progress_text_bytes', '2048'],
      ['progress_data_bytes', '16384'],
      ['scheduler_signal_capacity', '32'],
      ['projection_tool_output_chars', '24000'],
    ],
  ],
];
const tools = tab(
  'tools',
  'Tools',
  limits.flatMap(([group, rows]) => rows.map(([name, value]) => ({ label: `${group} · ${name}: ${value}` }))),
);

const tabs = [general, model, permissions, tools];
const swap = (index: number, replacement: PromptTab<Key>) => tabs.map((t, i) => (i === index ? replacement : t));

// --- stories ----------------------------------------------------------------------------------

type Args = {
  tabs: PromptTab<Key>[];
  selected: number;
  highlight: number;
  editingAt?: number;
  notes?: Record<number, string>;
  editLabel?: string;
  editError?: string;
};

const meta: Meta<Args> = {
  title: 'components/Config Prompt',
  args: { tabs, selected: 0, highlight: 0 },
  render: (args) => (
    <Viewport width={80}>
      <PromptPanel chip="Config" {...args} />
    </Viewport>
  ),
};
export default meta;

type Story = StoryObj<Args>;

/** /config opens on General: a form of fields with their saved values. */
export const General: Story = { name: '1. General' };

/** Enter on theme: its values replace the form; Enter saves, Esc returns. */
export const GeneralTheme: Story = {
  name: '2. General › Theme',
  args: {
    tabs: swap(0, tab('general', 'General', values('default', 'catppuccin', 'dracula', 'gruvbox', 'solarized'), { body: [{ tone: 'Muted', text: 'theme' }] })),
    highlight: 1,
  },
};

/** Enter on max agents: the inline editor opens under it. */
export const GeneralEditing: Story = {
  name: '3. General, editing max agents',
  args: { highlight: 1, editingAt: 1, notes: { 1: '4' }, editLabel: 'max agents' },
};

/** An invalid number: the error sits under the editor and nothing is saved. */
export const GeneralInvalid: Story = {
  name: '4. General, invalid number',
  args: { highlight: 1, editingAt: 1, notes: { 1: '0' }, editLabel: 'max agents', editError: 'Enter a whole number from 1 to 64.' },
};

/** The Model form: provider and model live together. */
export const Model: Story = { name: '5. Model', args: { selected: 1, highlight: 0 } };

/** Enter on provider: each shows whether Miso has a credential for it. */
export const ModelProvider: Story = {
  name: '6. Model › Provider',
  args: {
    tabs: swap(
      1,
      tab(
        'model',
        'Model',
        [
          { label: 'openai', description: 'Current · signed in' },
          { label: 'openrouter', description: 'Missing: set OPENROUTER_API_KEY' },
        ],
        { body: [{ tone: 'Muted', text: 'provider' }] },
      ),
    ),
    selected: 1,
    highlight: 1,
  },
};

/** After choosing a provider, its models follow; the pair is saved as model = "provider/model". */
export const ModelModels: Story = {
  name: '7. Model › OpenRouter models',
  args: {
    tabs: swap(
      1,
      tab('model', 'Model', values('anthropic/claude-opus-5-5', 'anthropic/claude-sonnet-5-5', 'openai/gpt-6.1-sol'), {
        body: [{ tone: 'Muted', text: 'openrouter models' }],
      }),
    ),
    selected: 1,
    highlight: 0,
  },
};

/** Shell rules and read roots from miso.toml; Enter on a rule offers Remove, + Add opens the editor. */
export const Permissions: Story = { name: '8. Permissions', args: { selected: 2, highlight: 1 } };

/** The tool limits, grouped; the long form scrolls in the band. */
export const Tools: Story = { name: '9. Tools', args: { selected: 3, highlight: 7 } };

/** An env var sets the model: the banner says which, and the rows cannot be opened. */
export const Locked: Story = {
  name: '10. Locked by env',
  args: {
    tabs: swap(1, {
      ...model,
      banner: 'Set by MISO_MODEL = openrouter/anthropic/claude-opus-5-5',
      options: model.options.map((o, i) => (i < 2 ? { ...o, description: 'set by MISO_MODEL' } : o)),
    }),
    selected: 1,
    highlight: 2,
  },
};

/** The save failed: the banner carries the error; the value still applied to this session. */
export const SaveFailed: Story = {
  name: '11. Save failed',
  args: {
    tabs: swap(0, { ...general, banner: 'Not saved: Failed to write config file ~/.config/miso/miso.toml: Permission denied' }),
    highlight: 0,
  },
};

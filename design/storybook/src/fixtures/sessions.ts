// Fixture Session: a flattened view (projection blocks plus the facts the selectors need), not a port of agent::Session.
import type { ItemId } from '../agent/protocol';
import type { RenderBlock } from '../views/projection/block';

export type TurnSummary = 'Idle' | 'Streaming' | 'AwaitingToolResponse' | 'Interrupted' | { Error: string };

export type ApprovalCall = { tool_item_id: ItemId; title: string; command: string; offered_rules: string[] };

export type Session = {
  id: string;
  blocks: RenderBlock[];
  turn: TurnSummary;
  waiting: ApprovalCall[];
  model: string;
  mode: string;
};

const base = { id: '00000000-0000-4000-8000-000000000001', model: 'gpt-5', mode: 'build' };

/** `views/banner.rs`: the startup banner, the first rows of main's Transcript. */
export const banner = [
  '',
  ' ▄▄       ▄▄                          │  version: 0.1.0',
  ' █ ▀▄▄▄▄▄▀ █    ▄   ▄ ▄▄▄  ▄▄▄  ▄▄    │  provider: openai',
  '▄▀         ▀▄   █▀▄▀█  █  █    █  █   │  model: gpt-5',
  '█ ▄▄▄   ▄▄▄ █   █   █  █   ▀▀▄ █  █   │  cwd: ~/code/miso',
  '▀▄    ▀    ▄▀   █   █ ▄█▄ ▄▄▄▀ ▀▄▄▀   │  theme: default',
  '  ▀▄▄   ▄▄▀                           │',
  '     ▀▀▀                              │',
  'sandbox: seatbelt (on)',
  '',
];

const toolBlocks: RenderBlock[] = [
  { UserBlock: { text: 'find the config loader and run the tests' } },
  { ItemCard: { kind: 'Thinking', title: '+ Thought: Look for the loader, then run cargo test.', body: [] } },
  { ItemCard: { kind: 'Search', title: 'Search', summary: 'fn load_config', body: ['src/config.rs:42', 'src/main.rs:17'] } },
  { ItemCard: { kind: 'Read', title: 'Read', summary: 'src/config.rs', body: ['120 lines'] } },
  {
    ItemCard: {
      kind: 'Shell',
      title: 'Shell',
      summary: 'cargo test',
      body: Array.from({ length: 12 }, (_, i) => `${i === 0 ? 'stdout: ' : ''}test config::case_${i + 1} ... ok`),
    },
  },
  { ItemCard: { kind: 'Edit', title: 'Edit', summary: 'src/config.rs', body: ['+ let path = dirs::config_dir();', '- let path = home();'] } },
  { AnswerBlock: { text: 'The loader is in src/config.rs and the tests pass.' } },
];

export const empty: Session = { ...base, blocks: [], turn: 'Idle', waiting: [] };

export const idle: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'hello' } }, { AnswerBlock: { text: 'Hi, how can I help?' } }],
  turn: 'Idle',
  waiting: [],
};

export const working: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'explain the layout' } }],
  turn: 'Streaming',
  waiting: [],
};

export const toolCards: Session = { ...base, blocks: toolBlocks, turn: 'Idle', waiting: [] };

export const longConversation: Session = {
  ...base,
  blocks: [
    ...toolBlocks,
    { UserBlock: { text: 'now rename the loader to load_settings' } },
    { ItemCard: { kind: 'Search', title: 'Search', summary: 'load_config', body: ['src/config.rs:42', 'src/main.rs:17', 'tests/config.rs:9'] } },
    { ItemCard: { kind: 'Edit', title: 'Edit', summary: 'src/main.rs', body: ['+ let cfg = load_settings();', '- let cfg = load_config();'] } },
    { AnswerBlock: { text: 'Renamed to load_settings in three files.' } },
    { UserBlock: { text: 'run the tests again' } },
    { ItemCard: { kind: 'Shell', title: 'Shell', summary: 'cargo test', body: ['stdout: test result: ok. 14 passed; 0 failed'] } },
    { AnswerBlock: { text: 'All 14 tests pass.' } },
  ],
  turn: 'Idle',
  waiting: [],
};

export const error: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'hello' } }],
  turn: { Error: 'provider returned 500' },
  waiting: [],
};

export const interrupted: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'refactor everything' } }],
  turn: 'Interrupted',
  waiting: [],
};

const call = (n: number, command: string, offered_rules: string[]): ApprovalCall => ({
  tool_item_id: `00000000-0000-4000-8000-0000000001${String(n).padStart(2, '0')}`,
  title: 'Shell',
  command,
  offered_rules,
});

export const oneWaiting: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'run the tests' } }],
  turn: 'AwaitingToolResponse',
  waiting: [call(1, 'cargo test', ['cargo test *'])],
};

export const oneWaitingNoRules: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'lint it' } }],
  turn: 'AwaitingToolResponse',
  waiting: [call(1, 'cargo clippy --all-targets', [])],
};

export const longCommand: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'run the release script' } }],
  turn: 'AwaitingToolResponse',
  waiting: [call(1, Array.from({ length: 16 }, (_, i) => `echo "step ${i + 1}" && sleep 1`).join('\n'), [])],
};

export const threeWaiting: Session = {
  ...base,
  blocks: [{ UserBlock: { text: 'build, test and lint' } }],
  turn: 'AwaitingToolResponse',
  waiting: [
    call(1, 'cargo build', ['cargo build *']),
    call(2, 'cargo test', ['cargo test *']),
    call(3, 'cargo clippy --all-targets', []),
  ],
};

export const sessions = {
  empty,
  idle,
  longConversation,
  oneWaitingNoRules,
  longCommand,
  working,
  toolCards,
  error,
  interrupted,
  oneWaiting,
  threeWaiting,
};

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

export const sessions = { idle, working, toolCards, error, interrupted, oneWaiting, threeWaiting };

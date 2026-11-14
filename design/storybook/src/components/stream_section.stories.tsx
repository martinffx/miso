import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions, type Session } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider } from '../store/ui';
import type { ItemKind, RenderBlock } from '../views/projection/block';
import { Viewport } from '../tui/viewport';
import { StreamSection } from './stream_section';

const meta: Meta = { title: 'components/Stream Section' };
export default meta;

const story = (blocks: RenderBlock[], width = 80): StoryObj => ({
  render: () => {
    const session: Session = { ...sessions.idle, blocks };
    return (
      <AgentStoreProvider session={session}>
        <UiStoreProvider initial={initialUiState}>
          <Viewport width={width}>
            <StreamSection />
          </Viewport>
        </UiStoreProvider>
      </AgentStoreProvider>
    );
  },
});

const card = (kind: ItemKind, summary: string, body: string[]): RenderBlock => ({
  ItemCard: { kind, title: kind, summary, body },
});
const rows = (n: number, label: string) => Array.from({ length: n }, (_, i) => `${label} ${i + 1}`);

export const UserBlock = story([{ UserBlock: { text: 'find the config loader\nand run the tests' } }]);

const kinds: ItemKind[] = ['Question', 'Shell', 'Search', 'Read', 'Write', 'Edit', 'Web', 'Docs', 'Git', 'Permission', 'Error', 'Unknown'];
export const ItemCardPerKind = story(kinds.map((k) => card(k, `${k.toLowerCase()} input`, ['first row', 'second row'])));

export const HiddenLines = story([
  card('Search', 'fn load_config', rows(8, 'src/match.rs:')),
  card('Shell', 'cargo test', rows(14, 'test case ... ok').map((r, i) => (i === 0 ? `stdout: ${r}` : r))),
]);

export const Thinking = story([{ ItemCard: { kind: 'Thinking', title: '+ Thought: Look for the loader, then run cargo test.', body: [] } }]);

export const AnswerBlock = story([{ AnswerBlock: { text: 'The loader is in src/config.rs.\n\nThe tests pass.' } }]);

export const FullTurn = story(sessions.toolCards.blocks);

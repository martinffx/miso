import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions, type Session } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider } from '../store/ui';
import { Viewport } from '../tui/viewport';
import { Root } from './root';

const meta: Meta = { title: 'components/Root' };
export default meta;

const story = (session: Session): StoryObj => ({
  render: () => (
    <AgentStoreProvider session={session}>
      <UiStoreProvider initial={{ ...initialUiState, git: { Branch: { name: 'main', diff: { insertions: 3, deletions: 1 } } } }}>
        <Viewport width={80}>
          <Root />
        </Viewport>
      </UiStoreProvider>
    </AgentStoreProvider>
  ),
});

/** Type and press Enter; include "run" to raise an approval. Ctrl-C twice arms and "quits". Click the grid for focus. */
export const Interactive = story(sessions.idle);
/** Starts with a call awaiting approval: 1-3 or Up/Down then Enter decides. */
export const WaitingCall: StoryObj = story(sessions.oneWaiting);

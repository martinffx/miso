import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider } from '../store/ui';
import type { GitSnapshot } from '../views/footer';
import { Viewport } from '../tui/viewport';
import { StatusBar } from './status_bar';

const meta: Meta = { title: 'components/Status Bar' };
export default meta;

const story = (git: GitSnapshot | null): StoryObj => ({
  render: () => (
    <AgentStoreProvider session={{ ...sessions.idle, model: 'openai/gpt-5' }}>
      <UiStoreProvider initial={{ ...initialUiState, git }}>
        <Viewport width={60}>
          <StatusBar />
        </Viewport>
      </UiStoreProvider>
    </AgentStoreProvider>
  ),
});

export const ModelOnly = story(null);
export const DetachedHead = story('NoBranch');
export const BranchWithDiff = story({ Branch: { name: 'main', diff: { insertions: 3, deletions: 1 } } });
export const UnbornBranch = story({ Branch: { name: 'main' } });

import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider, type UiState } from '../store/ui';
import { Viewport } from '../tui/viewport';
import { ModeLine } from './mode_line';

const meta: Meta = { title: 'components/Mode Line' };
export default meta;

const story = (ui: UiState): StoryObj => ({
  render: () => (
    <AgentStoreProvider session={{ ...sessions.idle, mode: 'code' }}>
      <UiStoreProvider initial={ui}>
        <Viewport width={60}>
          <ModeLine />
        </Viewport>
      </UiStoreProvider>
    </AgentStoreProvider>
  ),
});

export const Mode = story(initialUiState);
/** Armed with a far-off deadline so the story does not expire after 1.5 s. */
export const ExitConfirmation = story({ ...initialUiState, exit: { Armed: { until: Date.now() + 1e12 } } });

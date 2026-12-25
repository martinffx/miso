import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider, type UiState } from '../store/ui';
import { Line, Span } from '../tui/text';
import { Viewport } from '../tui/viewport';
import type { CopyOutcome } from '../views/footer';
import { ModeLine } from './mode_line';

const meta: Meta = { title: 'components/Mode Line' };
export default meta;

const story = (ui: UiState, copy?: CopyOutcome): StoryObj => ({
  render: () => (
    <AgentStoreProvider session={{ ...sessions.idle, mode: 'code' }}>
      <UiStoreProvider initial={ui}>
        <Viewport width={60}>
          <ModeLine copy={copy} />
        </Viewport>
      </UiStoreProvider>
    </AgentStoreProvider>
  ),
});

export const Mode = story(initialUiState);
/** Armed with a far-off deadline so the story does not expire after 1.5 s. */
export const ExitConfirmation = story({ ...initialUiState, exit: { Armed: { until: Date.now() + 1e12 } } });
export const Copied = story(initialUiState, 'Copied');
export const SentToTerminal = story(initialUiState, 'SentToTerminal');
export const CopyFailed = story(initialUiState, { Failed: 'the last copy has not finished' });

/** `ModeLineView::SelectMode`. The mock's UI Store has no select mode, so the line is drawn here. */
export const SelectMode: StoryObj = {
  render: () => (
    <Viewport width={60}>
      <Line>
        <Span style="accent_bold">{'  arrows move · space marks · enter copies · esc exits'}</Span>
      </Line>
    </Viewport>
  ),
};

/** `ModeLineView::Find`, drawn here as select mode's line is. */
export const Find: StoryObj = {
  render: () => (
    <Viewport width={60}>
      <Line>
        <Span style="accent_bold">{'  ctrl+n newer · ctrl+p older · enter stays · esc returns'}</Span>
      </Line>
    </Viewport>
  ),
};

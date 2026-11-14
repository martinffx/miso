import type { Meta, StoryObj } from '@storybook/react-vite';
import { useEffect } from 'react';
import { sessions, type Session } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider, useUiDispatch, type UiState } from '../store/ui';
import { Viewport } from '../tui/viewport';
import { ActivityRow } from './activity';

const meta: Meta = { title: 'components/Activity Row' };
export default meta;

/** Stands in for the frame tick: dispatches `Phase` so the spinner animates. */
function PhaseTicker() {
  const dispatch = useUiDispatch();
  useEffect(() => {
    let phase = 0;
    const timer = setInterval(() => dispatch({ Phase: ++phase }), 80);
    return () => clearInterval(timer);
  }, [dispatch]);
  return null;
}

const story = (session: Session, ui: UiState = initialUiState): StoryObj => ({
  render: () => (
    <AgentStoreProvider session={session}>
      <UiStoreProvider initial={ui}>
        <PhaseTicker />
        <Viewport width={60}>
          <ActivityRow />
        </Viewport>
      </UiStoreProvider>
    </AgentStoreProvider>
  ),
});

export const IdleHidden = story(sessions.idle);
export const Submitting = story(sessions.idle, { ...initialUiState, awaiting: 'submission-1' });
export const Working = story(sessions.working);
export const AwaitingToolResponse = story(sessions.oneWaiting);
export const Interrupted = story(sessions.interrupted);
export const ErrorTurn: StoryObj = { ...story(sessions.error), name: 'Error' };

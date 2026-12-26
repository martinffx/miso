import type { Meta, StoryObj } from '@storybook/react-vite';
import { sessions, type Session } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider, type UiState } from '../store/ui';
import { Viewport } from '../tui/viewport';
import { Root } from './root';

type Args = { width: number; height: number };

const meta: Meta<Args> = {
  title: 'screens/Screens',
  args: { width: 100, height: 30 },
  argTypes: { width: { control: 'number' }, height: { control: 'number' } },
};
export default meta;

/** A full interactive Root in a fixed-size terminal, seeded with a session and UI state. It is in
 *  Fullscreen Mode, as Miso is by default, unless the state says otherwise. */
const story = (
  session: Session,
  ui?: Partial<UiState>,
  initialNote?: { option: number; text: string },
): StoryObj<Args> => ({
  render: ({ width, height }) => (
    <AgentStoreProvider session={session}>
      <UiStoreProvider
        initial={{
          ...initialUiState,
          display_mode: 'Fullscreen',
          git: { Branch: { name: 'main', diff: { insertions: 3, deletions: 1 } } },
          ...ui,
        }}
      >
        <Viewport width={width} height={height}>
          <Root initialNote={initialNote} />
        </Viewport>
      </UiStoreProvider>
    </AgentStoreProvider>
  ),
});

/** Conversation: a new session, the banner alone over the Composer. */
export const EmptyStart = story(sessions.empty);
/** Conversation: more transcript than rows, so the view follows the latest. */
export const LongConversation = story(sessions.longConversation);
/** Conversation: the turn is streaming. */
export const Working = story(sessions.working);
/** Conversation: Thinking, Search, Read, Shell and Edit cards. */
export const ToolCards = story(sessions.toolCards);
/** Conversation: the turn ended in an error. */
export const ErrorTurn: StoryObj<Args> = { ...story(sessions.error), name: 'Error' };
/** Conversation: the turn was interrupted. */
export const Interrupted = story(sessions.interrupted);

/** Prompts: a call that offers no rules shows two options. */
export const Approval = story(sessions.oneWaitingNoRules);
/** Prompts: a call that offers rules shows three options. */
export const ApprovalOfferingRules = story(sessions.oneWaiting);
/** Prompts: three waiting calls shown as tabs. */
export const ThreeTabs = story(sessions.threeWaiting);
/** Approval: Tab opened a note on "Run and always allow"; it sits under that option. */
export const ApprovalWithNote = story(sessions.oneWaiting, undefined, { option: 1, text: 'only in this repo' });
/** Prompts: a 16-line command that clips in the prompt. */
export const LongCommand = story(sessions.longCommand);

/** Footer: Exit Confirmation armed with a far-off deadline so it stays armed. */
export const ExitConfirmation = story(sessions.idle, { exit: { Armed: { until: Date.now() + 1e12 } } });
/** Footer: detached HEAD, no branch name. */
export const DetachedHead = story(sessions.idle, { git: 'NoBranch' });
/** Transcript: held up the transcript; Esc follows again. */
export const Held = story(sessions.longConversation, { transcript: { Reading: 9 } });

/** Scrollback Mode (`fullscreen = false`): no banner entry, and the top clips like scrollback. */
export const Scrollback = story(sessions.longConversation, { display_mode: 'Scrollback' });

/** Footer: a 60-column terminal. */
export const NarrowTerminal: StoryObj<Args> = { ...story(sessions.idle), args: { width: 60 } };

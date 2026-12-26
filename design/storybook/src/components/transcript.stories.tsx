import type { Meta, StoryObj } from '@storybook/react-vite';
import { banner, sessions } from '../fixtures/sessions';
import { AgentStoreProvider } from '../store/agent';
import { initialUiState, UiStoreProvider, type Position } from '../store/ui';
import { FullHeight, Viewport } from '../tui/viewport';
import { renderBlocksToLines } from '../views/projection/render';
import { Transcript, type TranscriptProps } from './transcript';

const meta: Meta = { title: 'components/Transcript' };
export default meta;

const story = (position: Position, props: TranscriptProps = {}): StoryObj => ({
  render: () => (
    <AgentStoreProvider session={sessions.longConversation}>
      <UiStoreProvider initial={{ ...initialUiState, display_mode: 'Fullscreen', transcript: position }}>
        <Viewport width={80} height={16}>
          <FullHeight fill={<Transcript {...props} />} />
        </Viewport>
      </UiStoreProvider>
    </AgentStoreProvider>
  ),
});

/** The latest output shows and the control's row is blank. */
export const Following = story('Latest');
/** Held further up, with nothing new since. */
export const Held = story({ Reading: 9 });
/** Held, and output arrived after that. */
export const NewActivity = story({ Reading: 9 }, { initialHeldSince: sessions.toolCards.blocks });
/** Text marked by a drag, over what was held at the press; output arrived since. */
export const MouseSelection = story(
  { Reading: 9 },
  {
    initialHeldSince: sessions.toolCards.blocks,
    selection: { from: { row: 2, column: 8 }, to: { row: 5, column: 30 } },
  },
);
/** Select mode: the text from the mark to the cursor, the character under it included. */
export const KeyboardSelection = story(
  { Reading: 9 },
  { selection: { from: { row: 3, column: 2 }, to: { row: 4, column: 17 } } },
);
/** Find with matches: the newest is the current one, filled, and the others are not. */
export const FindMatches = story('Latest', { find: { query: 'test', current: 19 } });
/** Moved to an older match, the view held at it. */
export const FindCurrentMatch = story({ Reading: 9 }, { find: { query: 'load_', current: 1 } });
/** The query takes the follow control's row, and says that nothing matches. */
export const FindNoMatch = story('Latest', { find: { query: 'absent', current: 0 } });

/** The top row of the last page: the 15 rows the Transcript has above the control's. */
const lastPage = banner.length + renderBlocksToLines(sessions.longConversation.blocks, 80).length - 15;
/** Left by Enter in find on the last page: the view holds, and offers the way back with nothing below. */
export const EnterOnLastPage = story({ Reading: lastPage });

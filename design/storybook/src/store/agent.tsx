// crates/ui/store/src/agent.rs: the UI's one seam to the Agent. Reads the published Session, sends Commands.
import { action } from 'storybook/actions';
import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { Command } from '../agent/protocol';
import { createFakeAgent } from '../fixtures/fake_agent';
import type { Session } from '../fixtures/sessions';

/** Whether the UI can still reach the Agent. */
export type AgentLink = 'Connected' | 'SendFailed' | 'Closed';

type AgentStore = { session: Session; dispatch: (command: Command) => boolean };

const AgentContext = createContext<AgentStore | null>(null);
const logCommand = action('Command');

export function AgentStoreProvider({ session: initial, children }: { session: Session; children: ReactNode }) {
  const [session, setSession] = useState(initial);
  const agent = useRef<ReturnType<typeof createFakeAgent> | null>(null);
  useEffect(() => {
    agent.current = createFakeAgent(setSession);
    return () => agent.current?.dispose();
  }, []);
  const store = useMemo<AgentStore>(
    () => ({
      session,
      /** Logs `command` to the Actions panel, forwards it to the fake Agent, and says whether it was sent. */
      dispatch: (command) => {
        logCommand(command);
        agent.current?.handle(command);
        return true;
      },
    }),
    [session],
  );
  return <AgentContext.Provider value={store}>{children}</AgentContext.Provider>;
}

function useStore(): AgentStore {
  const store = useContext(AgentContext);
  if (!store) throw new Error('useAgentStore outside an AgentStoreProvider');
  return store;
}

/** Selector over the published Session: `AgentStore::select`. */
export function useAgentStore<T>(selector: (session: Session) => T): T {
  return selector(useStore().session);
}

/** `AgentStore::dispatch`. */
export function useAgentDispatch(): (command: Command) => boolean {
  return useStore().dispatch;
}

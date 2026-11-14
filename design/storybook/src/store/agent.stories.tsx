import type { Meta, StoryObj } from '@storybook/react-vite';
import type { Command } from '../agent/protocol';
import { Column } from '../tui/column';
import { Line, Span } from '../tui/text';
import { Viewport } from '../tui/viewport';
import { sessions } from '../fixtures/sessions';
import { AgentStoreProvider, useAgentDispatch, useAgentStore } from './agent';

const meta: Meta = { title: 'store/Agent Store' };
export default meta;

const id = '00000000-0000-4000-8000-000000000101';
const commands: [string, Command][] = [
  ['SubmitComposer "hello"', { SubmitComposer: { submission_id: crypto.randomUUID(), text: 'hello' } }],
  ['SubmitComposer "run ls"', { SubmitComposer: { submission_id: crypto.randomUUID(), text: 'run ls' } }],
  ['ToolApproval Approve', { ToolApproval: { tool_item_id: id, decision: { Approve: {} } } }],
  ['ToolApproval Deny', { ToolApproval: { tool_item_id: id, decision: { Deny: {} } } }],
  [
    'SessionCommand(ToolApproval Approve)',
    {
      SessionCommand: {
        session_id: sessions.oneWaiting.id,
        command: { ToolApproval: { tool_item_id: id, decision: { Approve: {} } } },
      },
    },
  ],
  ['Cancel', 'Cancel'],
];

function Panel() {
  const dispatch = useAgentDispatch();
  const session = useAgentStore((s) => s);
  return (
    <div>
      <div style={{ display: 'flex', gap: 8, padding: 8 }}>
        {commands.map(([label, command]) => (
          <button key={label} onClick={() => dispatch(command)}>
            {label}
          </button>
        ))}
      </div>
      <Viewport width={100}>
        <Column>
          {JSON.stringify(session, null, 1)
            .split('\n')
            .map((text, i) => (
              <Line key={i}>
                <Span style="secondary">{text}</Span>
              </Line>
            ))}
        </Column>
      </Viewport>
    </div>
  );
}

export const OneWaitingCall: StoryObj = {
  render: () => (
    <AgentStoreProvider session={sessions.oneWaiting}>
      <Panel />
    </AgentStoreProvider>
  ),
};

export const Idle: StoryObj = {
  render: () => (
    <AgentStoreProvider session={sessions.idle}>
      <Panel />
    </AgentStoreProvider>
  ),
};

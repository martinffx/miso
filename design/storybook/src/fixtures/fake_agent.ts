// Scripted fake Agent: no Rust counterpart. It rules the fixture Session as the real Agent would after a Command.
import type { Command } from '../agent/protocol';
import type { Session } from './sessions';

type Update = (change: (session: Session) => Session) => void;

const DELAY_MS = 1000;

export type FakeAgent = { handle: (command: Command) => void; dispose: () => void };

export function createFakeAgent(update: Update): FakeAgent {
  const timers = new Set<ReturnType<typeof setTimeout>>();
  const after = (change: (session: Session) => Session) => {
    const timer = setTimeout(() => {
      timers.delete(timer);
      update(change);
    }, DELAY_MS);
    timers.add(timer);
  };
  const answer = (text: string) => (s: Session): Session => ({
    ...s,
    blocks: [...s.blocks, { AnswerBlock: { text } }],
    turn: 'Idle',
  });

  const handle = (command: Command): void => {
    if (command === 'Cancel') {
      timers.forEach(clearTimeout);
      timers.clear();
      update((s) => ({ ...s, turn: 'Interrupted', waiting: [] }));
    } else if ('SessionCommand' in command) {
      handle(command.SessionCommand.command);
    } else if ('SubmitComposer' in command) {
      const { text } = command.SubmitComposer;
      update((s) => ({ ...s, blocks: [...s.blocks, { UserBlock: { text } }], turn: 'Streaming' }));
      if (text.includes('run')) {
        after((s) => ({
          ...s,
          turn: 'AwaitingToolResponse',
          waiting: [
            ...s.waiting,
            { tool_item_id: crypto.randomUUID(), title: 'Shell', command: text, offered_rules: [`${text.split(' ')[0]} *`] },
          ],
        }));
      } else {
        after(answer(`You said: ${text}`));
      }
    } else if ('ToolApproval' in command) {
      const { tool_item_id, decision } = command.ToolApproval;
      const approved = !('Deny' in decision);
      update((s) => {
        const call = s.waiting.find((c) => c.tool_item_id === tool_item_id);
        if (!call) return s;
        const card = approved
          ? { ItemCard: { kind: 'Shell' as const, title: call.title, summary: call.command, body: ['ok'] } }
          : { ItemCard: { kind: 'Permission' as const, title: call.title, summary: call.command, body: ['denied'] } };
        return { ...s, blocks: [...s.blocks, card], waiting: s.waiting.filter((c) => c !== call) };
      });
      update((s) => (s.waiting.length === 0 ? { ...s, turn: 'Streaming' } : s));
      after((s) => (s.turn === 'Streaming' && s.waiting.length === 0 ? answer('Done.')(s) : s));
    }
  };

  return { handle, dispose: () => timers.forEach(clearTimeout) };
}

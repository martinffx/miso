// src/ui/realm/model.rs (Model::update, interrupt) and src/ui/realm/components: the composed root layout.
import { action } from 'storybook/actions';
import { useEffect, useRef } from 'react';
import type { Command } from '../agent/protocol';
import type { InterruptSource, UiMsg } from '../realm/types';
import { useAgentDispatch, useAgentStore } from '../store/agent';
import { screen } from '../store/screen';
import { useUiDispatch, useUiStore } from '../store/ui';
import { Column } from '../tui/column';
import { FullHeight } from '../tui/viewport';
import { isArmed } from '../views/footer';
import { ActivityRow } from './activity';
import { Composer } from './composer';
import { ModeLine } from './mode_line';
import { PermissionPrompt } from './permission_prompt';
import { StatusBar } from './status_bar';
import { StreamSection } from './stream_section';
import { Transcript } from './transcript';

/** PHASE_PERIOD: how often the animation phase advances. */
const PHASE_PERIOD_MS = 250;

const logUiMsg = action('UiMsg');
const logQuit = action('quit');

export function Root({ initialNote }: { initialNote?: { option: number; text: string } } = {}) {
  const session = useAgentStore((s) => s);
  const dispatchAgent = useAgentDispatch();
  const dispatchUi = useUiDispatch();
  const awaiting = useUiStore((ui) => ui.awaiting);
  const exit = useUiStore((ui) => ui.exit);
  const fullscreen = useUiStore((ui) => ui.display_mode === 'Fullscreen');
  const held = useUiStore((ui) => ui.transcript !== 'Latest');

  // Derived each render, never stored. The mock has no Subagent's view or permissions panel.
  const { waiting } = session;
  const current = screen(session, null, false, waiting.length > 0 ? { kind: 'Approval', rows: 0 } : null);

  // The animation phase advances on a fixed interval.
  useEffect(() => {
    let phase = 0;
    const timer = setInterval(() => dispatchUi({ Phase: ++phase }), PHASE_PERIOD_MS);
    return () => clearInterval(timer);
  }, [dispatchUi]);

  // The Agent answered the submission: its blocks changed (take_awaiting).
  const seenBlocks = useRef(session.blocks);
  useEffect(() => {
    const changed = seenBlocks.current !== session.blocks;
    seenBlocks.current = session.blocks;
    if (changed && awaiting !== null) dispatchUi({ Awaiting: null });
  }, [session.blocks, awaiting, dispatchUi]);

  /** `scoped_to`: wraps a Command so it reaches the session that owns the prompt. */
  const scoped = (command: Command): Command => ({ SessionCommand: { session_id: session.id, command } });

  /** `Model::interrupt`. */
  const interrupt = (source: InterruptSource) => {
    // The Composer's `follow_held_view`: Esc on a held view follows and does nothing else.
    if (source === 'Esc' && fullscreen && held && !current.prompt) {
      dispatchUi({ ReadFrom: 'Latest' });
      return;
    }
    // A shown prompt decides this key: it cancels the turn (Owner::Root).
    if (current.prompt) {
      dispatchAgent(scoped('Cancel'));
      return;
    }
    const working =
      awaiting !== null || session.turn === 'Streaming' || session.turn === 'AwaitingToolResponse';
    if (working) {
      dispatchAgent('Cancel');
      dispatchUi({ Awaiting: null });
      dispatchUi({ Exit: null });
    } else if (source === 'CtrlC') {
      if (isArmed(exit, Date.now())) {
        logQuit('the mock cannot exit');
        dispatchUi({ Exit: null });
      } else {
        dispatchUi({ Exit: Date.now() });
      }
    }
  };

  /** `Model::update` for the UiMsg variants the mock has. */
  const update = (msg: UiMsg) => {
    logUiMsg(msg);
    if ('SubmitComposer' in msg) {
      const submission_id = crypto.randomUUID();
      dispatchAgent({ SubmitComposer: { submission_id, text: msg.SubmitComposer } });
      dispatchUi({ Awaiting: submission_id });
      dispatchUi({ Exit: null }); // composer_changed disarms
      if (fullscreen) dispatchUi({ ReadFrom: 'Latest' }); // MessageSent
    } else if ('Decide' in msg) {
      const [tool_item_id, decision] = msg.Decide;
      dispatchAgent(scoped({ ToolApproval: { tool_item_id, decision } }));
    } else {
      interrupt(msg.Interrupt);
    }
  };

  const footer = [
    <ActivityRow key="activity" />,
    // Always mounted: hidden keeps its draft while the prompt shows (height 0 in Rust).
    <Composer key="composer" hidden={current.keys !== 'Composer'} onMsg={update} />,
    current.prompt && (
      <PermissionPrompt key="prompt" calls={waiting} initialNote={initialNote} active={typeof current.keys === 'object' && 'Prompt' in current.keys} onMsg={update} />
    ),
    <StatusBar key="status" />,
    <ModeLine key="mode" />,
  ];

  if (fullscreen) return <FullHeight fill={<Transcript />}>{footer}</FullHeight>;
  return (
    <Column>
      <StreamSection />
      {footer}
    </Column>
  );
}

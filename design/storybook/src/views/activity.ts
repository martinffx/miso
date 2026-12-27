// crates/ui/components/src/activity.rs
import type { TurnSummary } from '../fixtures/sessions';
import { sanitizeTerminalText } from './text';
import { liveActivityStatus } from './thinking_indicator';

export type Activity = 'Awaiting' | 'Streaming' | 'AwaitingToolResponse' | 'Interrupted' | 'Error' | 'Idle';

export type ActivityProps = {
  turn: TurnSummary;
  interrupted: boolean;
  disconnected: boolean;
  materializing: boolean;
  awaiting: boolean;
  phase: number;
};

const isError = (turn: TurnSummary): turn is { Error: string } => typeof turn === 'object';

export function activity(p: ActivityProps): Activity {
  if (p.interrupted || p.turn === 'Interrupted') return 'Interrupted';
  if (isError(p.turn)) return 'Error';
  if (p.awaiting) return 'Awaiting';
  return p.turn;
}

const spinnerShows = (p: ActivityProps): boolean => {
  const a = activity(p);
  return !p.disconnected && !p.materializing && (a === 'Awaiting' || a === 'Streaming');
};

/** `ActivityProps::new`: an interrupted turn is interrupted, and only a showing spinner keeps its phase. */
export function activityProps(
  turn: TurnSummary,
  interrupted: boolean,
  disconnected: boolean,
  materializing: boolean,
  awaiting: boolean,
  phase: number,
): ActivityProps {
  const props: ActivityProps = {
    turn,
    interrupted: interrupted || turn === 'Interrupted',
    disconnected,
    materializing,
    awaiting,
    phase: 0,
  };
  if (spinnerShows(props)) props.phase = phase;
  return props;
}

export function visible(p: ActivityProps): boolean {
  const a = activity(p);
  return (
    a === 'Interrupted' ||
    a === 'Error' ||
    (!p.disconnected && (p.materializing || a === 'Awaiting' || a === 'Streaming'))
  );
}

function exceptionText(p: ActivityProps): string {
  const a = activity(p);
  if (a === 'Interrupted') return 'interrupted';
  if (a === 'Error' && isError(p.turn)) return `error: ${sanitizeTerminalText(p.turn.Error)}`;
  return '';
}

export function text(p: ActivityProps): string {
  if (!p.disconnected && p.materializing) return 'Reading files...';
  if (p.disconnected) return exceptionText(p);
  switch (activity(p)) {
    case 'Awaiting':
    case 'Streaming':
      return liveActivityStatus(p.phase);
    case 'AwaitingToolResponse':
      return 'awaiting tool response';
    default:
      return exceptionText(p);
  }
}

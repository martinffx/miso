// src/ui/realm/components/activity.rs
import { useMemo } from 'react';
import { useAgentStore } from '../store/agent';
import { useUiStore } from '../store/ui';
import { Line } from '../tui/text';
import { activityProps, text, visible, type ActivityProps } from '../views/activity';

/**
 * `activity_props`: the Session's turn, the UI Store's awaiting submission and phase. The mock has no
 * hold, disconnected Agent or materializing user turn, so those are false.
 */
export function useActivityProps(): ActivityProps {
  const turn = useAgentStore((session) => session.turn);
  const awaiting = useUiStore((ui) => ui.awaiting !== null);
  const phase = useUiStore((ui) => ui.phase);
  return useMemo(() => activityProps(turn, false, false, false, awaiting, phase), [turn, awaiting, phase]);
}

export function ActivityRow() {
  const props = useActivityProps();
  const row = useMemo(() => (visible(props) ? text(props) : null), [props]);
  return row === null ? null : <Line>{row}</Line>;
}

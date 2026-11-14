// src/ui/realm/components/mode_line.rs
import { useMemo } from 'react';
import { useAgentStore } from '../store/agent';
import { useUiStore } from '../store/ui';
import { isArmed, modeLineArmed } from '../views/footer';
import { Line, Span } from '../tui/text';
import type { ModeLineProps } from '../views/mode_line';

/** `mode_line_props`: the Session's mode (the startup mode when empty) and whether the exit window is open. */
export function useModeLineProps(startupMode: string): ModeLineProps {
  const sessionMode = useAgentStore((session) => session.mode);
  const mode = sessionMode === '' ? startupMode : sessionMode;
  const exit_armed = useUiStore((ui) => isArmed(ui.exit, Date.now()));
  return useMemo(() => ({ mode, exit_armed }), [mode, exit_armed]);
}

export function ModeLine({ startupMode = 'code' }: { startupMode?: string }) {
  const props = useModeLineProps(startupMode);
  const spans = useMemo(() => modeLineArmed(props.mode, props.exit_armed), [props]);
  return (
    <Line>
      {spans.map((span, i) => (
        <Span key={i} style={span.style}>
          {span.text}
        </Span>
      ))}
    </Line>
  );
}

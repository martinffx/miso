// src/ui/realm/components/mode_line.rs
import { useMemo } from 'react';
import { useAgentStore } from '../store/agent';
import { useUiStore } from '../store/ui';
import { copyOutcomeLine, isArmed, modeLineArmed, type CopyOutcome } from '../views/footer';
import { Line, Span } from '../tui/text';
import type { ModeLineProps } from '../views/mode_line';

/** `mode_line_props`: the Session's mode (the startup mode when empty) and whether the exit window is open. */
export function useModeLineProps(startupMode: string): ModeLineProps {
  const sessionMode = useAgentStore((session) => session.mode);
  const mode = sessionMode === '' ? startupMode : sessionMode;
  const exit_armed = useUiStore((ui) => isArmed(ui.exit, Date.now()));
  return useMemo(() => ({ mode, exit_armed }), [mode, exit_armed]);
}

/** `copy` stands for the UI Store's recent copy result, which a story seeds and never expires. */
export function ModeLine({ startupMode = 'code', copy }: { startupMode?: string; copy?: CopyOutcome }) {
  const props = useModeLineProps(startupMode);
  const spans = useMemo(
    () => (copy && !props.exit_armed ? copyOutcomeLine(copy) : modeLineArmed(props.mode, props.exit_armed)),
    [props, copy],
  );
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

// src/ui/realm/components/status_bar.rs
import { useMemo } from 'react';
import { useAgentStore } from '../store/agent';
import { useUiStore } from '../store/ui';
import { Line, Span } from '../tui/text';
import { statusBarLine } from '../views/footer';
import type { StatusBarProps } from '../views/status_bar';

/** `status_bar_props`: the Session's model and the UI Store's Git Snapshot. */
export function useStatusBarProps(): StatusBarProps {
  const model = useAgentStore((session) => session.model);
  const git = useUiStore((ui) => ui.git);
  return useMemo(() => ({ model, git }), [model, git]);
}

export function StatusBar() {
  const props = useStatusBarProps();
  const spans = useMemo(() => statusBarLine(props.model, props.git), [props]);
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

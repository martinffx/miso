// src/ui/realm/components/composer.rs
import { useState } from 'react';
import { useKeys } from '../tui/keys';
import { Line, Span } from '../tui/text';
import { useArea } from '../tui/viewport';
import type { UiMsg } from '../realm/types';

/** The Composer has no Selector: root passes its props, as the Model pushes into it. */
export type ComposerProps = {
  /** Height 0 in Rust: renders nothing but stays mounted, so the draft survives a prompt. */
  hidden: boolean;
  onMsg: (msg: UiMsg) => void;
  /** Seeds the draft (stories); the draft is local state afterwards. */
  initialDraft?: string;
};

export function Composer({ hidden, onMsg, initialDraft = '' }: ComposerProps) {
  const { width } = useArea();
  const [draft, setDraft] = useState(initialDraft);

  // key_to_action: Enter submits, a shift, ctrl or alt Enter inserts a newline.
  useKeys((key) => {
    if (key.code === 'Esc' || (key.ctrl && typeof key.code === 'object' && key.code.Char === 'c')) {
      onMsg({ Interrupt: key.code === 'Esc' ? 'Esc' : 'CtrlC' });
      return true;
    }
    if (key.code === 'Enter') {
      if (key.shift || key.ctrl || key.alt) {
        setDraft((d) => `${d}\n`);
      } else if (draft.trim() !== '') {
        onMsg({ SubmitComposer: draft });
        // Shortcut: Rust clears the draft in `Model::finish_accepted_submission`
        // (src/ui/realm/model.rs) after the submit is accepted; the mock clears
        // it here because root cannot reach the Composer's draft.
        setDraft('');
      }
      return true;
    }
    if (key.code === 'Backspace') {
      setDraft((d) => Array.from(d).slice(0, -1).join(''));
      return true;
    }
    if (typeof key.code === 'object' && !key.ctrl && !key.alt) {
      const ch = key.code.Char;
      setDraft((d) => d + ch);
      return true;
    }
    return false;
  }, !hidden);

  if (hidden) return null;

  const rule = '─'.repeat(width);
  return (
    <>
      <Line>
        <Span style="secondary">{rule}</Span>
      </Line>
      {draft.split('\n').map((text, i) => (
        <Line key={i}>
          <Span style={i === 0 ? 'accent_bold' : undefined}>{i === 0 ? '> ' : '  '}</Span>
          <Span>{text}</Span>
        </Line>
      ))}
      <Line>
        <Span style="secondary">{rule}</Span>
      </Line>
    </>
  );
}

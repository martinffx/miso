// Proposal: the fullscreen Plan Review. No Rust counterpart yet; today's is crates/ui/views/src/plan_review.rs.
import { useMemo, useState } from 'react';
import { Line, Span } from '../tui/text';
import { useKeys, type Key } from '../tui/keys';
import { useArea } from '../tui/viewport';
import { markdownRows } from '../views/markdown';
import { wrapWords } from '../views/text';

export type PlanDecision =
  | { Build: { context: 'Keep' | 'Clear'; feedback?: string } }
  | { Feedback: string }
  | 'Edit'
  | 'Dismiss';

export type PlanChoice = { label: string; context: 'Keep' | 'Clear'; disabled?: string };

export const AUTO_APPROVAL_CHOICES: PlanChoice[] = [
  { label: 'Yes, and use auto approval', context: 'Keep' },
  { label: 'Yes, clear context and use auto approval', context: 'Clear' },
];

const FEEDBACK_LABEL = 'Tell Miso what to change';
/** Cells before an option's label: `❯ 1. `. */
const OPTION_INDENT = 5;

/** `~/.miso/plans/<project>/<plan>.md`, cut from the left when the row is short; none when even the name is too long. */
function fitPath(path: string, room: number): string {
  if (path.length <= room) return path;
  const name = `…/${path.split('/').pop()}`;
  return name.length <= room ? name : '';
}

export function PlanReview({
  markdown,
  path,
  height,
  choices = AUTO_APPROVAL_CHOICES,
  editor = 'Nvim',
  initialScroll = 0,
  initialHighlight = 0,
  initialFeedback = '',
  onDecide,
}: {
  markdown: string;
  path: string;
  /** Rows of the terminal: the review takes all of them. */
  height: number;
  choices?: PlanChoice[];
  editor?: string;
  /** Rows scrolled past the top; `Infinity` is the end of the plan. */
  initialScroll?: number;
  /** The highlighted option; the one after the last choice is the feedback. */
  initialHighlight?: number;
  initialFeedback?: string;
  onDecide: (decision: PlanDecision) => void;
}) {
  const { width } = useArea();
  const [scroll, setScroll] = useState(initialScroll);
  const [highlight, setHighlight] = useState(initialHighlight);
  const [feedback, setFeedback] = useState(initialFeedback);

  const rows = useMemo(() => markdownRows(markdown, width - 2), [markdown, width]);
  const feedbackAt = choices.length;
  const typing = highlight === feedbackAt;
  const feedbackRows = feedback === '' ? [FEEDBACK_LABEL] : wrapWords(feedback, width - OPTION_INDENT - 1);

  // Everything below the plan: rules, question, blank, options, hint, line count and footer.
  const reasons = choices.filter((choice) => choice.disabled).length;
  const fixed = 4 + choices.length + reasons + feedbackRows.length + 3;
  const body = Math.max(1, height - fixed);
  const last = Math.max(0, rows.length - body);
  const top = Math.min(scroll, last);
  const below = last - top;

  const open = (index: number) => index === feedbackAt || !choices[index].disabled;
  const step = (by: number) => {
    let next = highlight;
    do next = (next + by + feedbackAt + 1) % (feedbackAt + 1);
    while (!open(next));
    setHighlight(next);
  };
  const build = (index: number, note?: string) =>
    onDecide({ Build: { context: choices[index].context, ...(note ? { feedback: note } : {}) } });

  const onKey = ({ code, ctrl, alt }: Key): boolean => {
    if (ctrl && (code === 'Up' || code === 'Down')) {
      setScroll(Math.max(0, Math.min(last, top + (code === 'Up' ? -3 : 3))));
    } else if (ctrl && typeof code === 'object' && code.Char === 'g') onDecide('Edit');
    else if (ctrl || alt) return false;
    else if (code === 'Esc') onDecide('Dismiss');
    else if (code === 'Up') step(-1);
    else if (code === 'Down') step(1);
    else if (code === 'BackTab') {
      const first = choices.findIndex((choice) => !choice.disabled);
      if (first >= 0) build(first, feedback.trim());
    } else if (code === 'Enter') {
      if (!typing) build(highlight);
      else if (feedback.trim() !== '') onDecide({ Feedback: feedback.trim() });
    } else if (typing && code === 'Backspace') setFeedback([...feedback].slice(0, -1).join(''));
    else if (typing && typeof code === 'object') setFeedback(feedback + code.Char);
    else if (typeof code === 'object' && /^\d$/.test(code.Char)) {
      const index = Number(code.Char) - 1;
      if (index < 0 || index > feedbackAt || !open(index)) return false;
      if (index === feedbackAt) setHighlight(index);
      else build(index);
    } else return false;
    return true;
  };
  useKeys(onKey, true);

  const marker = (index: number) => (
    <>
      <Span style={index === highlight ? 'accent_bold' : 'secondary'}>{index === highlight ? '❯ ' : '  '}</Span>
      <Span style="secondary">{`${index + 1}. `}</Span>
    </>
  );
  const more = [...(top > 0 ? [`↑ ${top}`] : []), ...(below > 0 ? [`↓ ${below}`] : [])].join(' · ');
  const head = `ctrl+g to edit in ${editor}`;
  const tail = 'esc to cancel';
  const shownPath = fitPath(path, width - head.length - tail.length - 6);

  return (
    <div style={{ height: `${height}lh`, overflow: 'hidden' }}>
      {Array.from({ length: body }, (_, i) => (
        <Line key={i}>
          {' '}
          {rows[top + i]?.map((span, j) => (
            <Span key={j} style={span.style}>
              {span.text}
            </Span>
          ))}
        </Line>
      ))}
      <Line>
        <Span style="subtle">{'╌'.repeat(width)}</Span>
      </Line>
      <Line>
        <Span style="accent_bold">{'─'.repeat(width)}</Span>
      </Line>
      <Line>
        <Span style="primary">Would you like to proceed?</Span>
      </Line>
      <Line />
      {choices.map((choice, i) => (
        <div key={i}>
          <Line>
            {marker(i)}
            <Span style={choice.disabled ? 'subtle' : i === highlight ? 'accent_bold' : 'primary'}>{choice.label}</Span>
          </Line>
          {choice.disabled && (
            <Line>
              <Span style="secondary">{' '.repeat(OPTION_INDENT) + choice.disabled}</Span>
            </Line>
          )}
        </div>
      ))}
      {feedbackRows.map((row, i) => (
        <Line key={`feedback.${i}`}>
          {i === 0 ? marker(feedbackAt) : ' '.repeat(OPTION_INDENT)}
          {feedback === '' && typing && <Span style="accent_reversed"> </Span>}
          <Span style={feedback !== '' ? 'primary' : typing ? 'secondary' : 'primary'}>{row}</Span>
          {feedback !== '' && typing && i === feedbackRows.length - 1 && <Span style="accent_reversed"> </Span>}
        </Line>
      ))}
      <Line>
        <Span style="secondary">
          {choices.some((choice) => !choice.disabled) && `${' '.repeat(OPTION_INDENT)}shift+tab to approve with this feedback`}
        </Span>
      </Line>
      <Line>
        <Span style="permission_accent">{more && `${more} more lines`}</Span>
      </Line>
      <Line>
        <Span style="secondary">{[head, ...(shownPath ? [shownPath] : []), tail].join(' · ')}</Span>
      </Line>
    </div>
  );
}

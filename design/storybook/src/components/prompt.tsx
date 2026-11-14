// src/ui/realm/components/prompt.rs
import { Fragment, type ReactNode } from 'react';
import { Line, Span } from '../tui/text';
import { useArea } from '../tui/viewport';
import { sanitizeTerminalText } from '../views/text';

export type PromptOption = { label: string; description?: string };

/** Where a tab stands, as set by the adapter. */
export type TabState = 'Open' | 'Sent' | 'Answered' | { Rejected: string };

/** How loud a body line is: Strong identifies the call, Muted explains it. */
export type Tone = 'Strong' | 'Muted';
export type BodyLine = { tone: Tone; text: string };

export type PromptTab<K> = {
  key: K;
  label: string;
  /** Lines of the body, already sanitised. */
  body: BodyLine[];
  options: PromptOption[];
  state: TabState;
};

const marker = (state: TabState) =>
  state === 'Open' ? '□' : state === 'Sent' ? '…' : state === 'Answered' ? '✔' : '!';

const toneStyle = (tone: Tone) => (tone === 'Strong' ? 'primary_bold' : 'secondary');

const footer = (tabs: number) =>
  ['Enter choose', '1-9 pick', ...(tabs > 1 ? ['←/→ call'] : []), 'Tab note', 'Esc cancel'].join(' · ');

/** A full-width horizontal rule: the panel's top and bottom edge (Block borders TOP | BOTTOM). */
function Rule() {
  const { width } = useArea();
  return (
    <Line>
      <Span style="accent_bold">{'─'.repeat(width)}</Span>
    </Line>
  );
}

/** tab_strip: one chip per call, the selected one filled; arrows show there is more than one. */
function TabStrip<K>({ tabs, selected }: { tabs: PromptTab<K>[]; selected: number }) {
  const many = tabs.length > 1;
  return (
    <Line>
      {many && <Span style="secondary">{'← '}</Span>}
      {tabs.map((tab, i) => (
        <Fragment key={i}>
          {i > 0 && ' '}
          <Span style={i === selected ? 'accent_reversed' : 'primary'}>
            {sanitizeTerminalText(` ${marker(tab.state)} ${tab.label} `)}
          </Span>
        </Fragment>
      ))}
      {many && <Span style="secondary">{' →'}</Span>}
    </Line>
  );
}

/** option_lines: `❯ N. label` on the highlighted option, accent_bold; the rest plain. */
function Options({ options, highlight }: { options: PromptOption[]; highlight: number }) {
  return (
    <>
      {options.map((option, i) => {
        const selected = i === highlight;
        return (
          <Fragment key={i}>
            <Line>
              <Span style={selected ? 'accent_bold' : 'primary'}>{`${selected ? '❯' : ' '} ${i + 1}. ${option.label}`}</Span>
            </Line>
            {option.description && (
              <Line>
                <Span style="secondary">{`     ${option.description}`}</Span>
              </Line>
            )}
          </Fragment>
        );
      })}
    </>
  );
}

/** The shared panel, drawn only: the adapter owns the tabs, selection and highlight. */
export function PromptPanel<K>({
  chip,
  tabs,
  selected,
  highlight,
}: {
  chip: string;
  tabs: PromptTab<K>[];
  selected: number;
  highlight: number;
}): ReactNode {
  const tab = tabs[selected];
  const status =
    tab && tab.state !== 'Open'
      ? tab.state === 'Sent'
        ? 'Sent; waiting for the agent.'
        : tab.state === 'Answered'
          ? 'Answered.'
          : tab.state.Rejected
      : undefined;
  return (
    <>
      <Rule />
      <Line>
        <Span style="accent_bold">{sanitizeTerminalText(chip)}</Span>
      </Line>
      <Rule />
      <TabStrip tabs={tabs} selected={selected} />
      <Line />
      {tab && (
        <>
          {status && (
            <Line>
              <Span style="secondary">{status}</Span>
            </Line>
          )}
          {tab.body.map((line, i) => (
            <Line key={i}>
              <Span style="secondary">{' │ '}</Span>
              <Span style={toneStyle(line.tone)}>{line.text}</Span>
            </Line>
          ))}
          <Line />
          <Options options={tab.options} highlight={highlight} />
          <Line />
        </>
      )}
      <Line>
        <Span style="secondary">{footer(tabs.length)}</Span>
      </Line>
      <Rule />
    </>
  );
}

// src/ui/realm/components/prompt.rs
import { Fragment, type ReactNode } from 'react';
import { Line, Span } from '../tui/text';
import type { StyleName } from '../theme';
import { NestedArea, useArea } from '../tui/viewport';
import { sanitizeTerminalText, wrapWords } from '../views/text';

export type PromptOption = { label: string; description?: string };

/** Where a tab stands, as set by the adapter. */
export type TabState = 'Open' | 'Sent' | 'Answered' | { Rejected: string };

/** How loud a body line is: Strong identifies the call, Muted explains it. */
export type Tone = 'Strong' | 'Muted';
export type BodyLine = { tone: Tone; text: string };

export type PromptTab<K> = {
  key: K;
  label: string;
  /** One line pinned under the tab strip that scrolling cannot hide, such as a warning. */
  banner?: string;
  /** Lines of the body, already sanitised. */
  body: BodyLine[];
  options: PromptOption[];
  state: TabState;
};

const marker = (state: TabState) =>
  state === 'Open' ? '□' : state === 'Sent' ? '…' : state === 'Answered' ? '✔' : '!';

const toneStyle = (tone: Tone) => (tone === 'Strong' ? 'primary_bold' : 'secondary');

const footer = (tabs: number) =>
  [...(tabs > 1 ? ['←/→ call'] : []), 'Tab note', 'Esc cancel'].join(' · ');

/** A full-width horizontal rule: the panel's top and bottom edge (Block borders TOP | BOTTOM). The top one carries the chip as its title. */
function Rule({ title }: { title?: string }) {
  const { width } = useArea();
  const head = title === undefined ? '' : `── ${sanitizeTerminalText(title)} `;
  return (
    <Line>
      <Span style="accent_bold">{head + '─'.repeat(Math.max(0, width - [...head].length))}</Span>
    </Line>
  );
}

/** Rows of `text` wrapped at words, each indented by `indent` cells (a hanging indent). */
function Indented({ text, indent, style }: { text: string; indent: number; style: StyleName }) {
  const { width } = useArea();
  return (
    <>
      {wrapWords(text, width - indent).map((row, i) => (
        <Line key={i}>
          <Span style={style}>{' '.repeat(indent) + row}</Span>
        </Line>
      ))}
    </>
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

/** Cells a description or note is indented by: under the option's label. */
const OPTION_INDENT = 5;

/**
 * option_lines: `❯ N. label` on the highlighted option, accent_bold; the rest plain, in consecutive rows.
 * A saved note shows under its option; the editor, when open, replaces it on its own option.
 */
function Options({
  options,
  highlight,
  editingAt,
  notes = {},
  editLabel = 'note',
  editError,
}: {
  options: PromptOption[];
  highlight: number;
  editingAt?: number;
  notes?: Record<number, string>;
  editLabel?: string;
  editError?: string;
}) {
  return (
    <>
      {options.map((option, i) => {
        const selected = i === highlight;
        return (
          <Fragment key={i}>
            <Line>
              <Span style={selected ? 'accent_bold' : 'primary'}>{`${selected ? '❯' : ' '} ${i + 1}. ${option.label}`}</Span>
            </Line>
            {option.description && <Indented text={option.description} indent={OPTION_INDENT} style="secondary" />}
            {editingAt === i ? (
              <>
                <Line>
                  <Span style="secondary">{' '.repeat(OPTION_INDENT) + `${editLabel}: `}</Span>
                  <Span style="primary">{notes[i] ?? ''}</Span>
                  <Span style="accent_reversed">{' '}</Span>
                </Line>
                {editError && <Indented text={editError} indent={OPTION_INDENT} style="accent_bold" />}
              </>
            ) : (
              notes[i] !== undefined && (
                <Line>
                  <Span style="secondary">{' '.repeat(OPTION_INDENT) + 'note: ' + notes[i]}</Span>
                </Line>
              )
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
  editingAt,
  notes,
  editLabel,
  editError,
}: {
  chip: string;
  tabs: PromptTab<K>[];
  selected: number;
  highlight: number;
  /** The option whose note editor is open, if any. */
  editingAt?: number;
  /** Saved notes by option index. */
  notes?: Record<number, string>;
  /** The open editor's label; `note` by default (a config field names itself, e.g. `max agents`). */
  editLabel?: string;
  /** An error shown under the open editor, such as an invalid number. */
  editError?: string;
}): ReactNode {
  const { width } = useArea();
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
      <Rule title={chip} />
      <div style={{ padding: '0 2ch' }}>
        <NestedArea width={width - 4}>
      <TabStrip tabs={tabs} selected={selected} />
      <Line />
      {tab?.banner && <Indented text={tab.banner} indent={0} style="accent_bold" />}
      {tab && (
        <>
          {status && (
            <Line>
              <Span style="secondary">{status}</Span>
            </Line>
          )}
          {tab.body.flatMap((line, i) =>
            wrapWords(line.text, width - 3).map((row, j) => (
              <Line key={`${i}.${j}`}>
                <Span style="secondary">{' │ '}</Span>
                <Span style={toneStyle(line.tone)}>{row}</Span>
              </Line>
            )),
          )}
          <Line />
          <Options
            options={tab.options}
            highlight={highlight}
            editingAt={editingAt}
            notes={notes}
            editLabel={editLabel}
            editError={editError}
          />
          <Line />
        </>
      )}
      <Line>
        <Span style="secondary">{footer(tabs.length)}</Span>
      </Line>
        </NestedArea>
      </div>
      <Rule />
    </>
  );
}

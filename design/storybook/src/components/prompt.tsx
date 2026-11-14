// src/ui/realm/components/prompt.rs
import { Fragment, type ReactNode } from 'react';
import { Column } from '../tui/column';
import { Panel } from '../tui/panel';
import { Line, Span } from '../tui/text';
import { sanitizeTerminalText } from '../views/text';

export type PromptOption = { label: string; description?: string };

/** Where a tab stands, as set by the adapter. */
export type TabState = 'Open' | 'Sent' | 'Answered' | { Rejected: string };

export type PromptTab<K> = {
  key: K;
  label: string;
  /** Lines of the body, already sanitised. */
  body: string[];
  options: PromptOption[];
  state: TabState;
};

const marker = (state: TabState) =>
  state === 'Open' ? '○' : state === 'Sent' ? '…' : state === 'Answered' ? '✓' : '!';

const FOOTER = [
  'Enter: confirm • 1-9: choose • ↑/↓: option • Tab: note • Esc: cancel',
  '←/→: tab • Home/End, Ctrl-↑/↓: scroll',
];

/** tab_strip: one cell per tab, the selected one in accent_bold. Only drawn when there is more than one tab. */
function TabStrip<K>({ tabs, selected }: { tabs: PromptTab<K>[]; selected: number }) {
  return (
    <Line>
      {tabs.map((tab, i) => (
        <Span key={i} style={i === selected ? 'accent_bold' : 'secondary'}>
          {sanitizeTerminalText(`${marker(tab.state)} ${tab.label}`)}
          {'  '}
        </Span>
      ))}
    </Line>
  );
}

/** option_lines: `> N. label` on the highlighted option, accent_bold; the rest primary_bold. */
function Options({ options, highlight }: { options: PromptOption[]; highlight: number }) {
  return (
    <>
      {options.map((option, i) => {
        const style = i === highlight ? 'accent_bold' : 'primary_bold';
        return (
          <Fragment key={i}>
            <Line>
              <Span style={style}>{`${i === highlight ? '>' : ' '} ${i + 1}. ${option.label}`}</Span>
            </Line>
            {option.description && (
              <Line>
                <Span style={style}>{`    ${option.description}`}</Span>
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
    <Panel title={sanitizeTerminalText(` ${chip} `)} style="accent_bold">
      {tabs.length > 1 && <TabStrip tabs={tabs} selected={selected} />}
      {tab && (
        <>
          {status && (
            <Line>
              <Span style="secondary">{status}</Span>
            </Line>
          )}
          <Column style="primary_bold">
            {tab.body.map((line, i) => (
              <Line key={i}>{line}</Line>
            ))}
          </Column>
          <Options options={tab.options} highlight={highlight} />
        </>
      )}
      <Column style="secondary">
        {FOOTER.map((line) => (
          <Line key={line}>{line}</Line>
        ))}
      </Column>
    </Panel>
  );
}

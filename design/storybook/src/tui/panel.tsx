import type { ReactNode } from 'react';
import { styleClass, type StyleName } from '../theme';
import { Line } from './text';
import { NestedArea, useArea } from './viewport';

/** A column of `│` cells as tall as its row; the clip hides the excess. */
function Side({ style }: { style: StyleName }) {
  return (
    <div className={`relative w-[1ch] shrink-0 overflow-hidden ${styleClass(style)}`}>
      <div className="absolute inset-0 overflow-hidden whitespace-pre leading-[1.25]">{'│\n'.repeat(200)}</div>
    </div>
  );
}

/** Block::bordered().title(..).border_style(..): the border is cells; the style covers border and title only. */
export function Panel({
  title,
  style,
  children,
}: {
  title?: string;
  style: StyleName;
  children?: ReactNode;
}) {
  const { width } = useArea();
  const inner = Math.max(0, width - 2);
  const head = [...(title ?? '')].slice(0, inner).join('');
  const top = `┌${head}${'─'.repeat(inner - [...head].length)}┐`;
  const bottom = `└${'─'.repeat(inner)}┘`;
  return (
    <div>
      <Line>
        <span className={styleClass(style)}>{top}</span>
      </Line>
      <div className="flex">
        <Side style={style} />
        <div style={{ width: `${inner}ch` }}>
          <NestedArea width={inner}>{children}</NestedArea>
        </div>
        <Side style={style} />
      </div>
      <Line>
        <span className={styleClass(style)}>{bottom}</span>
      </Line>
    </div>
  );
}

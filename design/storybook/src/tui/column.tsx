import { Children, type ReactNode } from 'react';
import { styleClass, type StyleName } from '../theme';

/** Layout::vertical: children stack top to bottom, each taking its own line count (Constraint::Length). `style` is `Paragraph::style`: the base style of every row. */
export function Column({ children, style }: { children: ReactNode; style?: StyleName }) {
  return (
    <div className={`flex flex-col${style ? ` ${styleClass(style)}` : ''}`}>
      {Children.map(children, (child) => (
        <div className="shrink-0">{child}</div>
      ))}
    </div>
  );
}

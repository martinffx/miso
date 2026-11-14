import type { ReactNode } from 'react';
import { styleClass, type StyleName } from '../theme';

/** Span::styled(text, theme.<style>) */
export function Span({ style, children }: { style?: StyleName; children?: ReactNode }) {
  return <span className={style ? styleClass(style) : undefined}>{children}</span>;
}

/** Line: one terminal row, never wraps, clips at the Viewport edge. */
export function Line({ children }: { children?: ReactNode }) {
  return <div className="h-[1.25em] overflow-hidden whitespace-pre">{children}</div>;
}

/** A run of text with one theme style, the unit views hand to components. */
export type StyledSpan = { text: string; style: StyleName };

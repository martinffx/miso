import { Children, createContext, useContext, useEffect, useRef, type ReactNode } from 'react';

export type Area = { width: number; height: number };

const AreaContext = createContext<Area | null>(null);

/** `area: Rect` passed to `view`. Height is unbounded in the mock, so it is the line count the Column assigns. */
export function useArea(): Area {
  const area = useContext(AreaContext);
  if (!area) throw new Error('useArea outside a Viewport');
  return area;
}

/** Gives children a smaller `area` (a Block's inner Rect). */
export function NestedArea({ width, children }: { width: number; children: ReactNode }) {
  return <AreaContext.Provider value={{ width, height: 0 }}>{children}</AreaContext.Provider>;
}

/** Fullscreen Mode's `Layout::vertical`: `fill` takes every row the children below it leave. Needs a Viewport with a `height`. */
export function FullHeight({ fill, children }: { fill: ReactNode; children?: ReactNode }) {
  return (
    <div className="flex h-full min-h-0 flex-col">
      {fill}
      {Children.map(children, (child) => (
        <div className="shrink-0">{child}</div>
      ))}
    </div>
  );
}

/** The spare rows of a `FullHeight`. Short content sits at the top; `follow` clips the top of long content, else the bottom. */
export function Fill({ follow, children }: { follow: boolean; children: ReactNode }) {
  if (!follow) return <div className="min-h-0 flex-1 overflow-hidden">{children}</div>;
  return (
    <div className="flex min-h-0 flex-1 flex-col-reverse overflow-hidden">
      <div className="flex-1" />
      <div className="shrink-0">{children}</div>
    </div>
  );
}

/** The terminal Viewport: a monospace grid, 1 cell = 1ch. Sole source for useArea. `height` is the terminal window's rows, used only for the frame: content sits at the bottom and older lines clip at the top, like scrollback. */
export function Viewport({ width = 80, height, children }: { width?: number; height?: number; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => ref.current?.focus(), []);
  return (
    <AreaContext.Provider value={{ width, height: 0 }}>
      <div
        ref={ref}
        tabIndex={0}
        onClick={() => ref.current?.focus()}
        // Focus never leaves the grid: Tab and Shift+Tab are inert (the mock has no cycling).
        onKeyDown={(e) => e.key === 'Tab' && e.preventDefault()}
        className={`bg-terminal-bg text-terminal-fg font-mono text-[14px] leading-[1.25] outline-none focus:ring-1 focus:ring-subtle${height === undefined ? '' : ' flex flex-col justify-end overflow-hidden'}`}
        // A terminal window's inner margin (mock chrome): 1 cell each side, half a row top and bottom.
        // The frame grows by the margin so the grid stays exactly width x height cells.
        style={{
          boxSizing: 'content-box',
          padding: '0.5lh 1ch',
          width: `${width}ch`,
          ...(height === undefined ? {} : { height: `${height}lh` }),
        }}
      >
        {children}
      </div>
    </AreaContext.Provider>
  );
}

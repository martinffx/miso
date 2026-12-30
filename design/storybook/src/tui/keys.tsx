import { useEffect, useRef } from 'react';

/** crossterm KeyEvent subset. */
export type Key = {
  code: 'Enter' | 'Esc' | 'Tab' | 'BackTab' | 'Up' | 'Down' | 'Left' | 'Right' | 'Backspace' | { Char: string };
  ctrl?: true;
  shift?: true;
  alt?: true;
};

const named: Record<string, Exclude<Key['code'], { Char: string }>> = {
  Enter: 'Enter',
  Escape: 'Esc',
  Tab: 'Tab',
  ArrowUp: 'Up',
  ArrowDown: 'Down',
  ArrowLeft: 'Left',
  ArrowRight: 'Right',
  Backspace: 'Backspace',
};

export function toKey(e: KeyboardEvent): Key | null {
  if (e.metaKey) return null;
  if (e.key === 'Tab' && e.shiftKey) return { code: 'BackTab' };
  const code = named[e.key] ?? (e.key.length === 1 ? { Char: e.key } : null);
  if (!code) return null;
  const key: Key = { code };
  if (e.ctrlKey) key.ctrl = true;
  if (e.shiftKey && code === 'Enter') key.shift = true;
  if (e.altKey) key.alt = true;
  return key;
}

/** Component::on(&Event). The handler returns true when it handled the key; the key is then preventDefault-ed. */
export function useKeys(handler: (key: Key) => boolean, active: boolean) {
  const latest = useRef(handler);
  latest.current = handler;
  useEffect(() => {
    if (!active) return;
    const onKeyDown = (e: KeyboardEvent) => {
      // The Viewport prevents Tab to hold focus; Shift+Tab still reaches the View that has the keys.
      if (e.defaultPrevented && !(e.key === 'Tab' && e.shiftKey)) return;
      const key = toKey(e);
      if (key && latest.current(key)) e.preventDefault();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [active]);
}

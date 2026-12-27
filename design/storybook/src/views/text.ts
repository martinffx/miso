// crates/ui/components/src/text.rs

/** `sanitize_terminal_text`: strips escape sequences and control characters, expands tabs to 4-column stops. */
export function sanitizeTerminalText(input: string): string {
  const chars = [...input];
  let out = '';
  let column = 0;
  for (let i = 0; i < chars.length; i++) {
    const ch = chars[i];
    if (ch === '\u001b') {
      const next = chars[++i];
      if (next === '[') {
        // CSI: up to and including a final byte in @..~
        while (++i < chars.length && !(chars[i] >= '@' && chars[i] <= '~'));
      } else if (next === ']') {
        // OSC: up to BEL or ESC \
        while (++i < chars.length) {
          if (chars[i] === '\u0007') break;
          if (chars[i] === '\u001b' && chars[i + 1] === '\\') {
            i++;
            break;
          }
        }
      }
      continue;
    }
    if (ch === '\n') {
      out += ch;
      column = 0;
    } else if (ch === '\t') {
      const spaces = 4 - (column % 4);
      out += ' '.repeat(spaces);
      column += spaces;
    } else if (!/[\u0000-\u001f\u007f-\u009f]/.test(ch)) {
      out += ch;
      column += 1; // one cell per char in the mock
    }
  }
  return out;
}

/**
 * `wrap_words`: rows of at most `width` cells, broken after a run of spaces so words stay whole.
 * Every character is kept (joining the rows gives back `text`): spaces at a break stay at the end
 * of the row they follow, and a word wider than a row is split.
 */
export function wrapWords(text: string, width: number): string[] {
  const max = Math.max(1, width);
  const rows: string[] = [];
  let row: string[] = [];
  for (const token of text.match(/\S*\s*/g)?.filter((t) => t !== '') ?? []) {
    const chars = [...token];
    const word = [...token.trimEnd()];
    if (row.length > 0 && row.length + word.length > max) {
      rows.push(row.join(''));
      row = [];
    }
    let rest = word;
    while (row.length + rest.length > max) {
      rows.push([...row, ...rest.slice(0, max - row.length)].join(''));
      rest = rest.slice(max - row.length);
      row = [];
    }
    row.push(...rest, ...chars.slice(word.length));
  }
  rows.push(row.join(''));
  return rows;
}

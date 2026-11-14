// src/ui/views/text.rs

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

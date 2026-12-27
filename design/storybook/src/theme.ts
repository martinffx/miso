// Mirrors UiTheme field names in crates/ui/components/src/theme.rs. Theme colour classes live here; tui/ adds layout and terminal-chrome classes.
// Tokens are declared in index.css @theme.
export type StyleName =
  | 'accent_bold'
  | 'secondary'
  | 'primary_bold'
  | 'primary'
  | 'accent_reversed'
  | 'user_block_text'
  | 'answer_text'
  | 'item_card_prefix'
  | 'item_card_body'
  | 'thinking_accent'
  | 'shell_accent'
  | 'search_accent'
  | 'read_accent'
  | 'edit_accent'
  | 'web_accent'
  | 'docs_accent'
  | 'git_accent'
  | 'permission_accent'
  | 'error_accent'
  | 'diff_add'
  | 'diff_delete'
  | 'muted'
  | 'subtle';

const styles: Record<StyleName, string> = {
  accent_bold: 'text-accent_bold font-bold',
  secondary: 'text-secondary',
  primary_bold: 'text-primary_bold font-bold',
  // Plain body text: the primary_bold colour without the weight.
  primary: 'text-primary_bold',
  // accent_bold + Modifier::REVERSED: a filled chip.
  accent_reversed: 'bg-accent_bold text-terminal-bg font-bold',
  user_block_text: 'text-user_block_text',
  answer_text: 'text-answer_text',
  item_card_prefix: 'text-item_card_prefix font-bold',
  item_card_body: 'text-item_card_body',
  thinking_accent: 'text-thinking_accent font-bold',
  shell_accent: 'text-shell_accent font-bold',
  search_accent: 'text-search_accent font-bold',
  read_accent: 'text-read_accent font-bold',
  edit_accent: 'text-edit_accent font-bold',
  web_accent: 'text-web_accent font-bold',
  docs_accent: 'text-docs_accent font-bold',
  git_accent: 'text-git_accent font-bold',
  permission_accent: 'text-permission_accent font-bold',
  error_accent: 'text-error_accent font-bold',
  diff_add: 'text-diff_add',
  diff_delete: 'text-diff_delete',
  muted: 'text-muted',
  subtle: 'text-subtle',
};

export const styleClass = (name: StyleName): string => styles[name];

// crates/ui/components/src/exit_summary.rs
// The header (components/banner.rs) is drawn here in plain text, and the number formats
// (components/footer.rs) are copied: the mock has neither on its own.

const LOGO = [
  ' ▄▄       ▄▄',
  ' █ ▀▄▄▄▄▄▀ █    ▄   ▄ ▄▄▄  ▄▄▄  ▄▄',
  '▄▀         ▀▄   █▀▄▀█  █  █    █  █',
  '█ ▄▄▄   ▄▄▄ █   █   █  █   ▀▀▄ █  █',
  '▀▄    ▀    ▄▀   █   █ ▄█▄ ▄▄▄▀ ▀▄▄▀',
  '  ▀▄▄   ▄▄▀',
  '     ▀▀▀',
];
const LOGO_WIDTH = 35;

export type Selection = {
  version: string;
  provider: string;
  model: string;
  cwd: string;
  theme: string;
  sandbox: string;
};

/** `banner::header`: the cat at rest beside the selection details, the sandbox state under them. */
export function header({ version, provider, model, cwd, theme, sandbox }: Selection): string[] {
  const details = [
    `version: ${version}`,
    `provider: ${provider}`,
    `model: ${model}`,
    `cwd: ${cwd}`,
    `theme: ${theme}`,
  ];
  const rows = LOGO.map(
    (row, i) => `${row.padEnd(LOGO_WIDTH)}   │${details[i] ? `  ${details[i]}` : ''}`,
  );
  return [...rows, sandbox];
}

type Tokens = { input: number; cached: number; output: number };

/** `cost` is in millionths of a dollar. */
export type Amounts = { tokens: Tokens; cost: number; cost_incomplete: boolean };

/** The Session's totals, and each model's share of them in order of first use. */
export type SessionUsage = Amounts & { by_model: (Amounts & { model: string })[] };

export type ResumableSession = { id: string; usage: SessionUsage };

const formatTokens = (count: number): string => {
  if (count < 1_000) return `${count}`;
  const [unit, suffix] = count < 1_000_000 ? [1_000, 'k'] : [1_000_000, 'M'];
  return `${Math.floor(count / unit)}.${Math.floor((count % unit) / (unit / 10))}${suffix}`;
};

const formatCost = ({ cost, cost_incomplete }: Amounts): string | null => {
  if (cost === 0 && cost_incomplete) return null;
  const suffix = cost_incomplete ? '+' : '';
  if (cost > 0 && cost < 10_000) return `<$0.01${suffix}`;
  return `$${(Math.round(cost / 10_000) / 100).toFixed(2)}${suffix}`;
};

const amounts = (used: Amounts): string => {
  const { input, cached, output } = used.tokens;
  const parts = [`↑${formatTokens(input)} ↓${formatTokens(output)}`, `⟳${formatTokens(cached)}`, formatCost(used)];
  return parts.filter(Boolean).join(' · ');
};

/** `SessionUsage::unattributed`: the totals less every model's row. */
const unattributed = (usage: SessionUsage): Amounts | null => {
  const rest = (total: number, of: (row: Amounts) => number) =>
    usage.by_model.reduce((left, row) => left - of(row), total);
  const tokens = {
    input: rest(usage.tokens.input, (row) => row.tokens.input),
    cached: rest(usage.tokens.cached, (row) => row.tokens.cached),
    output: rest(usage.tokens.output, (row) => row.tokens.output),
  };
  const cost = rest(usage.cost, (row) => row.cost);
  if (!tokens.input && !tokens.cached && !tokens.output && !cost) return null;
  return { tokens, cost, cost_incomplete: usage.cost_incomplete };
};

const usageRows = (usage: SessionUsage): [string, Amounts][] => {
  const rows = usage.by_model.map((row): [string, Amounts] => [row.model, row]);
  const rest = unattributed(usage);
  if (rest) rows.push(['unattributed', rest]);
  if (rows.length > 1) rows.push(['total', usage]);
  return rows;
};

export function lines(headerLines: string[], { id, usage }: ResumableSession): string[] {
  const summary = [...headerLines, '', `Resume    miso --resume ${id}`];
  const rows = usageRows(usage);
  if (rows.length) {
    const width = Math.max(...rows.map(([label]) => label.length));
    summary.push('', 'Usage', ...rows.map(([label, used]) => `  ${label.padEnd(width + 2)}${amounts(used)}`));
  }
  return summary;
}

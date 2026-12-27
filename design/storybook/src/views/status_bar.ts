// crates/ui/components/src/status_bar.rs
import type { GitSnapshot } from './footer';

export type StatusBarProps = {
  /** The Model ID shown. */
  model: string;
  git: GitSnapshot | null;
};

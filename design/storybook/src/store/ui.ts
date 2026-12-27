// crates/ui/store/src/ui.rs, subset: phase, awaiting, git, exit, display_mode, transcript.
import { createContext, createElement, useContext, useReducer, type Dispatch, type ReactNode } from 'react';
import { arm, type ExitConfirmation, type GitSnapshot } from '../views/footer';

export type DisplayMode = 'Scrollback' | 'Fullscreen';

/** Where the Transcript is read from: the latest output, or held with this row at the top. */
export type Position = 'Latest' | { Reading: number };

export type UiState = {
  /** The launch-time display mode. */
  display_mode: DisplayMode;
  /** Main's Position; the mock has no Subagent's view. */
  transcript: Position;
  /** The animation phase of the current frame. */
  phase: number;
  /** A submission was sent (its id) and the Agent has not answered. */
  awaiting: string | null;
  /** The latest Git Snapshot, once a probe has returned one. */
  git: GitSnapshot | null;
  /** Whether the Exit Confirmation window is open. */
  exit: ExitConfirmation;
};

export const initialUiState: UiState = {
  display_mode: 'Scrollback',
  transcript: 'Latest',
  phase: 0,
  awaiting: null,
  git: null,
  exit: 'Disarmed',
};

export type UiAction =
  /** The Transcript is read from here. */
  | { ReadFrom: Position }
  /** A frame began in this animation phase. */
  | { Phase: number }
  /** A submission is awaiting the Agent's answer, or none is. */
  | { Awaiting: string | null }
  /** A probe returned this Git Snapshot. */
  | { Git: GitSnapshot }
  /** The Exit Confirmation window opened at this time (epoch ms), or closed. */
  | { Exit: number | null };

/** The pure reducer: `fn(state, action) -> state`. */
export function reduce(state: UiState, action: UiAction): UiState {
  if ('ReadFrom' in action) return { ...state, transcript: action.ReadFrom };
  if ('Phase' in action) return { ...state, phase: action.Phase };
  if ('Awaiting' in action) return { ...state, awaiting: action.Awaiting };
  if ('Git' in action) return { ...state, git: action.Git };
  return { ...state, exit: action.Exit === null ? 'Disarmed' : arm(action.Exit) };
}

const UiStateContext = createContext<UiState | null>(null);
const UiDispatchContext = createContext<Dispatch<UiAction> | null>(null);

/** Holds the UI Store: `useReducer(reduce)`. */
export function UiStoreProvider({ initial = initialUiState, children }: { initial?: UiState; children?: ReactNode }) {
  const [state, dispatch] = useReducer(reduce, initial);
  return createElement(
    UiDispatchContext.Provider,
    { value: dispatch },
    createElement(UiStateContext.Provider, { value: state }, children),
  );
}

/** Selector over the UI Store: `UiStore::select`. */
export function useUiStore<T>(selector: (state: UiState) => T): T {
  const state = useContext(UiStateContext);
  if (!state) throw new Error('useUiStore outside a UiStoreProvider');
  return selector(state);
}

/** `UiStore::dispatch`. */
export function useUiDispatch(): (action: UiAction) => void {
  const dispatch = useContext(UiDispatchContext);
  if (!dispatch) throw new Error('useUiDispatch outside a UiStoreProvider');
  return dispatch;
}

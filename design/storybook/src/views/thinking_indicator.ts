// src/ui/views/thinking_indicator.rs
export const THINKING_SPINNER_FRAMES = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

export const thinkingSpinnerFrame = (tick: number): string =>
  THINKING_SPINNER_FRAMES[tick % THINKING_SPINNER_FRAMES.length];

export const liveActivityStatus = (tick: number): string => `${thinkingSpinnerFrame(tick)} working...`;

// crates/ui/components/src/thinking_indicator.rs
export const ACTIVITY_SPINNER_FRAMES = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
export const THINKING_PULSE_FRAMES = ['⏺', '⏺', ' ', ' '];

export const activitySpinnerFrame = (tick: number): string =>
  ACTIVITY_SPINNER_FRAMES[tick % ACTIVITY_SPINNER_FRAMES.length];

export const thinkingPulseFrame = (tick: number): string =>
  THINKING_PULSE_FRAMES[tick % THINKING_PULSE_FRAMES.length];

export const liveActivityStatus = (tick: number): string => `${activitySpinnerFrame(tick)} working...`;

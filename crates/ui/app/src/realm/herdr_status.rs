//! The Program Status miso reports to herdr as OSC 7501, so a herdr pane shows it as idle,
//! working or blocked.

use std::io::{self, Write};

/// What miso reports to the hosting terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgramStatus {
    Idle,
    Working,
    Blocked,
    /// Miso is leaving: the pane no longer reports a status.
    Clear,
}

/// Blocked wins over working: a turn waiting on the user is still an active turn.
pub(crate) fn derive(waits_on_user: bool, active: bool) -> ProgramStatus {
    if waits_on_user {
        ProgramStatus::Blocked
    } else if active {
        ProgramStatus::Working
    } else {
        ProgramStatus::Idle
    }
}

pub(crate) fn sequence(status: ProgramStatus) -> &'static str {
    match status {
        ProgramStatus::Idle => "\x1b]7501;state=idle:app=miso\x1b\\",
        ProgramStatus::Working => "\x1b]7501;state=working:app=miso\x1b\\",
        ProgramStatus::Blocked => "\x1b]7501;state=blocked:app=miso\x1b\\",
        ProgramStatus::Clear => "\x1b]7501;state=clear:app=miso\x1b\\",
    }
}

/// Whether miso runs in a herdr pane, read from the environment once at the boundary.
pub(crate) fn in_herdr() -> bool {
    std::env::var_os("HERDR_PANE_ID").is_some()
}

/// Clears the pane's status on stdout when in herdr, for exits that skip the terminal restore.
pub fn clear_if_herdr() {
    if in_herdr() {
        let mut out = io::stdout();
        let _ = out
            .write_all(sequence(ProgramStatus::Clear).as_bytes())
            .and_then(|()| out.flush());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_lets_blocked_win_over_working_over_idle() {
        assert_eq!(derive(false, false), ProgramStatus::Idle);
        assert_eq!(derive(false, true), ProgramStatus::Working);
        assert_eq!(derive(true, false), ProgramStatus::Blocked);
        assert_eq!(derive(true, true), ProgramStatus::Blocked);
    }

    #[test]
    fn sequence_is_the_osc_7501_report_for_each_state() {
        for (status, state) in [
            (ProgramStatus::Idle, "idle"),
            (ProgramStatus::Working, "working"),
            (ProgramStatus::Blocked, "blocked"),
            (ProgramStatus::Clear, "clear"),
        ] {
            assert_eq!(
                sequence(status),
                format!("\x1b]7501;state={state}:app=miso\x1b\\")
            );
        }
    }
}

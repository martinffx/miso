//! Schedule the Status Bar's Git Snapshot probes: at most one runs, with one rerun queued. A new
//! root supersedes both.

/// Keeps at most one probe running, with at most one rerun queued behind it.
///
/// Pure bookkeeping: the caller starts a probe when a method returns true.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ProbeSchedule {
    #[default]
    Idle,
    Running,
    RunningQueued,
}

impl ProbeSchedule {
    /// A probe was requested. True means start one now.
    #[must_use = "true means start a probe now"]
    pub(super) fn request(&mut self) -> bool {
        match self {
            Self::Idle => {
                *self = Self::Running;
                true
            }
            Self::Running | Self::RunningQueued => {
                *self = Self::RunningQueued;
                false
            }
        }
    }

    /// The caller starts a probe now whose answer replaces the running one's, which is for
    /// another root. A queued rerun was for that root too, so it is dropped.
    pub(super) fn supersede(&mut self) {
        *self = Self::Running;
    }

    /// The running probe finished. True means start the one queued rerun now.
    #[must_use = "true means start the queued rerun now"]
    pub(super) fn finished(&mut self) -> bool {
        match self {
            Self::RunningQueued => {
                *self = Self::Running;
                true
            }
            Self::Running | Self::Idle => {
                *self = Self::Idle;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_starts_a_probe_when_idle() {
        let mut schedule = ProbeSchedule::default();
        assert!(schedule.request());
        assert_eq!(schedule, ProbeSchedule::Running);
    }

    #[test]
    fn requests_while_running_collapse_into_one_queued_rerun() {
        let mut schedule = ProbeSchedule::default();
        assert!(schedule.request());

        assert!(!schedule.request());
        assert!(!schedule.request());
        assert_eq!(schedule, ProbeSchedule::RunningQueued);

        assert!(schedule.finished(), "the queued rerun starts now");
        assert_eq!(schedule, ProbeSchedule::Running);
        assert!(!schedule.finished(), "only one rerun was queued");
        assert_eq!(schedule, ProbeSchedule::Idle);
    }

    #[test]
    fn finishing_with_nothing_queued_goes_idle() {
        let mut schedule = ProbeSchedule::default();
        let _ = schedule.request();

        assert!(!schedule.finished());
        assert_eq!(schedule, ProbeSchedule::Idle);
        assert!(schedule.request(), "the next request starts immediately");
    }

    #[test]
    fn superseding_leaves_one_probe_running_and_none_queued() {
        let mut schedule = ProbeSchedule::default();
        let _ = schedule.request();
        let _ = schedule.request();

        schedule.supersede();

        assert_eq!(schedule, ProbeSchedule::Running);
        assert!(!schedule.finished(), "the queued rerun was dropped");
    }

    #[test]
    fn a_stray_finish_while_idle_stays_idle() {
        let mut schedule = ProbeSchedule::default();
        assert!(!schedule.finished());
        assert_eq!(schedule, ProbeSchedule::Idle);
    }
}

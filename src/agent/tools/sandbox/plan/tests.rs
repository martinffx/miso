use super::*;
use crate::agent::tools::sandbox::launch::ShellSandbox;
use crate::agent::tools::sandbox::policy::SandboxPolicy;
use crate::agent::tools::shell_input::Justification;
use miso_core::config::SandboxMode;

fn justification() -> Justification {
    "needs network".to_owned().try_into().unwrap()
}

fn available(availability: &Availability) -> bool {
    !matches!(availability, Availability::Unavailable(_))
}

fn sandbox(mode: SandboxMode, availability: Availability) -> ShellSandbox {
    ShellSandbox::new(mode, availability, || {
        Ok(SandboxPolicy::for_test("/work", &["/work"], &[], &[], None))
    })
    .unwrap()
}

/// Both modes x 3 availabilities x 2 containments, through the Sandbox a mode and an
/// availability make.
#[test]
fn plan_call_truth_table() {
    let availabilities = [
        Availability::Available(Backend::Seatbelt),
        Availability::Available(Backend::Bubblewrap("/usr/bin/bwrap".into())),
        Availability::Unavailable("no bwrap".into()),
    ];
    let containments = [
        Containment::Sandboxed,
        Containment::Unsandboxed(justification()),
    ];
    let mut cases = 0;
    for mode in [SandboxMode::On, SandboxMode::Off] {
        for availability in &availabilities {
            for containment in &containments {
                cases += 1;
                let active = mode != SandboxMode::Off && available(availability);
                let expected = match (containment, active) {
                    (Containment::Sandboxed, true) => Ok(Run::Sandboxed),
                    (Containment::Unsandboxed(_), false) => Err(ShellParseError {
                        code: ShellErrorCode::InvalidArguments,
                        message: "unsandboxed is only accepted while a sandbox is active".into(),
                    }),
                    _ => Ok(Run::Unsandboxed),
                };
                let got = sandbox(mode, availability.clone()).plan(containment);
                assert_eq!(got, expected, "{mode:?} {availability:?} {containment:?}");
            }
        }
    }
    assert_eq!(cases, 12);
}

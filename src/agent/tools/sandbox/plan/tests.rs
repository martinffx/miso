use super::*;
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::tools::sandbox::launch::ShellSandbox;
use crate::agent::tools::sandbox::policy::SandboxPolicy;
use crate::config::SandboxMode;

fn justification() -> Justification {
    "needs network".to_owned().try_into().unwrap()
}

fn offer() -> Vec<PermissionRule> {
    vec![PermissionRule::try_from("cargo test".to_owned()).unwrap()]
}

fn verdicts() -> [Verdict; 2] {
    [Verdict::Permitted, Verdict::Prompt { offer: offer() }]
}

fn available(availability: &Availability) -> bool {
    !matches!(availability, Availability::Unavailable(_))
}

fn sandbox(mode: SandboxMode, availability: Availability) -> ShellSandbox {
    ShellSandbox::new(mode, availability, || {
        Ok(SandboxPolicy::for_test(
            "/work",
            &["/work"],
            &[],
            &[],
            &[],
            None,
        ))
    })
    .unwrap()
}

/// All 3 modes x 3 availabilities x 2 containments, each under both verdicts, through the
/// Sandbox a mode and an availability make.

#[test]
fn plan_call_truth_table() {
    let availabilities = [
        Availability::Seatbelt,
        Availability::Bubblewrap("/usr/bin/bwrap".into()),
        Availability::Unavailable("no bwrap".into()),
    ];
    let containments = [
        Containment::Sandboxed,
        Containment::Unsandboxed(justification()),
    ];
    let mut cases = 0;
    for mode in [SandboxMode::On, SandboxMode::Prompt, SandboxMode::Off] {
        for availability in &availabilities {
            for containment in &containments {
                for verdict in verdicts() {
                    cases += 1;
                    let active = mode != SandboxMode::Off && available(availability);
                    let got =
                        sandbox(mode, availability.clone()).plan(containment, verdict.clone());
                    let expected = match (containment, active) {
                        (Containment::Unsandboxed(reason), true) => Ok(CallPlan {
                            gate: Gate::UserOnly(reason.clone()),
                            run: Run::Unsandboxed,
                        }),
                        (Containment::Unsandboxed(_), false) => Err(ShellParseError {
                            code: ShellErrorCode::InvalidArguments,
                            message: "unsandboxed is only accepted while a sandbox is active"
                                .into(),
                        }),
                        (Containment::Sandboxed, true) if mode == SandboxMode::On => Ok(CallPlan {
                            gate: Gate::Open,
                            run: Run::Sandboxed,
                        }),
                        (Containment::Sandboxed, true) => Ok(CallPlan {
                            gate: Gate::Rules(verdict),
                            run: Run::Sandboxed,
                        }),
                        (Containment::Sandboxed, false) => Ok(CallPlan {
                            gate: Gate::Rules(verdict),
                            run: Run::Unsandboxed,
                        }),
                    };
                    assert_eq!(got, expected, "{mode:?} {availability:?} {containment:?}");
                }
            }
        }
    }
    assert_eq!(cases, 36);
}

#[test]
fn an_unsandboxed_request_gets_no_offer_whatever_the_verdict() {
    for verdict in verdicts() {
        let plan = plan_call(
            Some(ActiveMode::Prompt),
            &Containment::Unsandboxed(justification()),
            verdict,
        )
        .unwrap();
        assert_eq!(plan.gate, Gate::UserOnly(justification()));
    }
}

#[test]
fn plan_call_over_the_active_mode() {
    for verdict in verdicts() {
        let sandboxed = |active| plan_call(active, &Containment::Sandboxed, verdict.clone());
        let plan = |gate, run| Ok(CallPlan { gate, run });
        assert_eq!(
            sandboxed(Some(ActiveMode::On)),
            plan(Gate::Open, Run::Sandboxed)
        );
        assert_eq!(
            sandboxed(Some(ActiveMode::Prompt)),
            plan(Gate::Rules(verdict.clone()), Run::Sandboxed)
        );
        assert_eq!(
            sandboxed(None),
            plan(Gate::Rules(verdict.clone()), Run::Unsandboxed)
        );
        let request = Containment::Unsandboxed(justification());
        assert!(plan_call(None, &request, verdict.clone()).is_err());
    }
}

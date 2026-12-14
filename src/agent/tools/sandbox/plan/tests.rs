use super::*;
use crate::agent::shell_permissions::PermissionRule;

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

/// All 3 modes x 3 availabilities x 2 containments, each under both verdicts.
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
                    let got = plan_call(mode, availability, containment, verdict.clone());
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
            SandboxMode::On,
            &Availability::Seatbelt,
            &Containment::Unsandboxed(justification()),
            verdict,
        )
        .unwrap();
        assert_eq!(plan.gate, Gate::UserOnly(justification()));
    }
}

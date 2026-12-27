use super::*;

/// Test-only fixture construction, mirroring `ToolItem::fixture` below.
impl ToolItemLifecycle {
    /// A `Denied` settlement whose clearance is not a denial, for tests that need a value the
    /// transitions refuse to build.
    pub(in crate::agent::types) fn ungated_denial_for_test() -> Self {
        Self::Settled(Settlement {
            result: crate::miso_core::tool::ToolResult::Denied {
                message: "no".into(),
            },
            clearance: Clearance::Ungated(ToolPreparation::Unprepared),
        })
    }

    /// Builds a lifecycle value directly from a `(status, output)` pair,
    /// panicking if the pairing isn't valid.
    pub(in crate::agent::types) fn fixture_lifecycle(
        status: ToolItemStatus,
        output: Option<crate::miso_core::tool::ToolResult>,
    ) -> Self {
        // Approval-gated states cannot exist without their facts, so the
        // fixture supplies a default gate for them; use `fixture_gated` to
        // choose the arguments and prompt.
        let gate = || {
            ToolGate::new(
                serde_json::json!({}),
                crate::miso_core::tool::ApprovalRequest {
                    subject: crate::miso_core::tool::ApprovalSubject::Other,
                    title: "approve".into(),
                    details: serde_json::json!({}),
                },
            )
        };
        match (status, output) {
            (ToolItemStatus::Pending, None) => Self::pending(),
            (ToolItemStatus::Running, None) => Self::running_without_gate(),
            (ToolItemStatus::AwaitingApproval, None) => Self::AwaitingApproval {
                gate: gate(),
                review: GateReview::Manual,
            },
            (ToolItemStatus::Approved, None) => {
                Self::Approved(Approval::new(gate(), Approver::Auto))
            }
            (status, Some(result)) => {
                assert_eq!(
                    Self::settled_status(&result),
                    status,
                    "fixture status must match its result"
                );
                // A provider call that ran needs canonical arguments; a
                // denial needs its gate.
                let clearance = match status {
                    ToolItemStatus::Denied => Clearance::Denied(gate()),
                    ToolItemStatus::Completed | ToolItemStatus::Interrupted => {
                        Clearance::Ungated(ToolPreparation::Prepared(serde_json::json!({})))
                    }
                    _ => Clearance::Ungated(ToolPreparation::Unprepared),
                };
                Self::Settled(Settlement { result, clearance })
            }
            (status, None) => panic!("fixture status {status:?} needs a result"),
        }
    }
}

/// Test-only fixture construction. Call sites across the crate used to write
/// out `ToolItem`'s full nine-field struct literal by hand at every fixture
/// site; this is the one place that boilerplate lives now, ahead of the
/// `ToolItemLifecycle` fold (miso-0ff.27) collapsing `status`/`output` into a
/// single field the way `ToolItemOrigin` already collapsed
/// `provider_item_id`/`call_id` (miso-0ff.22).
impl ToolItem {
    /// Builds a fixture with a unique synthetic provider origin and no
    /// canonical_arguments/approval/source_sha256 — the common case at most
    /// call sites. Use the
    /// `with_*` builders below to override any of those.
    pub(crate) fn fixture(
        name: impl Into<String>,
        input: impl Into<String>,
        status: ToolItemStatus,
        output: Option<crate::miso_core::tool::ToolResult>,
    ) -> Self {
        let id = uuid::Uuid::new_v4();
        Self {
            id,
            origin: ToolItemOrigin::provider(
                format!("fc_fixture_{id}"),
                format!("call_fixture_{id}"),
            ),
            name: name.into(),
            lifecycle: ToolItemLifecycle::fixture_lifecycle(status, output).into(),
            input: input.into(),
            source_sha256: None,
            question: QuestionCache::default(),
        }
    }

    pub(crate) fn with_id(mut self, id: ItemId) -> Self {
        self.id = id;
        self
    }

    pub(crate) fn with_origin(mut self, origin: ToolItemOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// Builds a fixture gated on approval (`AwaitingApproval` or `Approved`)
    /// carrying its canonical arguments and approval prompt.
    pub(crate) fn fixture_gated(
        name: impl Into<String>,
        input: impl Into<String>,
        status: ToolItemStatus,
        arguments: serde_json::Value,
        approval: crate::miso_core::tool::ApprovalRequest,
    ) -> Self {
        let mut item = Self::fixture(name, input, ToolItemStatus::Pending, None);
        let gate = ToolGate::new(arguments, approval);
        item.lifecycle = match status {
            ToolItemStatus::AwaitingApproval => ToolItemLifecycle::AwaitingApproval {
                gate,
                review: GateReview::Manual,
            },
            ToolItemStatus::Approved => {
                ToolItemLifecycle::Approved(Approval::new(gate, Approver::Auto))
            }
            other => panic!("fixture_gated needs a gated status, got {other:?}"),
        }
        .into();
        item
    }

    /// A `question` call waiting for the user's answer.
    pub(crate) fn fixture_asked(input: impl Into<String>) -> Self {
        let mut item = Self::fixture("question", input, ToolItemStatus::Pending, None);
        item.lifecycle = item
            .lifecycle
            .asked()
            .expect("an unprepared call can be asked");
        item
    }

    /// Attaches canonical arguments and an approval prompt to a fixture that
    /// is not itself awaiting approval (`Pending`, `Running` or settled).
    pub(crate) fn with_gate(
        mut self,
        arguments: serde_json::Value,
        approval: crate::miso_core::tool::ApprovalRequest,
    ) -> Self {
        let gate = ToolGate::new(arguments, approval);
        let approved = || Approval::new(gate.clone(), Approver::Auto);
        let ToolLifecycle::Exec(lifecycle) = self.lifecycle else {
            panic!("with_gate applies to executable calls");
        };
        self.lifecycle = match lifecycle {
            ToolItemLifecycle::Pending(_) => {
                panic!("with_gate needs a call that has been gated (Running or settled)")
            }
            ToolItemLifecycle::Running(_) => {
                ToolItemLifecycle::Running(Admitted::Approved(approved()))
            }
            ToolItemLifecycle::Settled(settlement) => {
                let clearance = match settlement.clearance {
                    Clearance::Denied(_) => Clearance::Denied(gate.clone()),
                    _ => Clearance::Approved(approved()),
                };
                ToolItemLifecycle::Settled(Settlement::new(settlement.result, clearance).unwrap())
            }
            gated @ (ToolItemLifecycle::AwaitingApproval { .. }
            | ToolItemLifecycle::Approved(_)) => gated,
        }
        .into();
        self
    }

    pub(crate) fn with_source_sha256(mut self, source_sha256: impl Into<String>) -> Self {
        self.source_sha256 = Some(source_sha256.into());
        self
    }

    /// Overrides the fixture's lifecycle with an already-built `ToolResult`,
    /// settling it directly. Useful when the caller already has a
    /// `ToolResult` in hand (e.g. from `ToolResult::from_execution`) rather
    /// than a bare status/output pair.
    pub(crate) fn with_result(mut self, result: crate::miso_core::tool::ToolResult) -> Self {
        // A provider call that ran has canonical arguments; prepare an
        // unprepared fixture the way the scheduler would.
        if self.origin.is_provider()
            && matches!(
                self.lifecycle,
                ToolLifecycle::Exec(ToolItemLifecycle::Pending(ToolPreparation::Unprepared))
            )
        {
            self.lifecycle =
                ToolItemLifecycle::Pending(ToolPreparation::Prepared(serde_json::json!({}))).into();
        }
        self.lifecycle = self
            .lifecycle
            .settled(result)
            .expect("fixture result must be settleable (denials need a gate)");
        self
    }
}

//! Putting the Sessions the store follows together from `turns` replies (`miso_client::Assembly`):
//! the root after an `attach`, and each Subagent it asks for.

use super::*;

impl Remote {
    /// `attach` was answered: asks for the turns of the root it is of.
    pub(super) fn assemble(&mut self, attached: Box<Snapshot>) {
        let (assembly, call) = Assembly::new(attached);
        // A call that cannot be sent leaves the copy as it is: the reconnect that follows brings
        // a whole one.
        self.recovery = if self.write(call.id, call.call).is_ok() {
            self.assembly = Some(assembly);
            Recovery::Assembling
        } else {
            Recovery::Following
        };
    }

    /// An update that arrived while the root's turns are on the way.
    pub(super) fn assembling(&mut self, session_id: Uuid, update: Update) {
        let Some(assembly) = &mut self.assembly else {
            return;
        };
        match assembly.apply(session_id, update) {
            Ok(()) => {}
            Err(Gap::Closed) => self.reopen(),
            Err(gap @ (Gap::Lagged | Gap::Fold(_))) => {
                tracing::warn!(%gap, "attaching again");
                self.attach();
            }
        }
    }

    /// The Daemon answered `turns` call `id`, about the root or a Subagent.
    pub(super) fn turns_answered(&mut self, id: RequestId, reply: TurnsReply) {
        if self.recovery != Recovery::Assembling {
            self.subagent_answered(id, reply);
            return;
        }
        match self.assembly.as_mut().and_then(|a| a.answered(id, reply)) {
            Some(Assembling::Ask(call)) => {
                // As in `assemble`.
                let _ = self.write(call.id, call.call);
            }
            Some(Assembling::Done { snapshot, later }) => {
                self.fold_snapshot(*snapshot);
                for (session_id, update) in later {
                    self.message(ServerMessage::SessionUpdate { session_id, update });
                }
            }
            None => {}
        }
    }

    /// The Daemon refused call `id`; whether it was a `turns` call, which is then dealt with.
    pub(super) fn turns_refused(&mut self, id: RequestId, error: &RpcError) -> bool {
        if self.recovery != Recovery::Assembling {
            return self.subagent_refused(id, error);
        }
        let Some(assembly) = self.assembly.as_mut().filter(|a| a.asked() == id) else {
            return false;
        };
        match assembly.refused(error) {
            Some(call) => {
                let _ = self.write(call.id, call.call);
            }
            None => self.lose(&format!("the daemon would not reopen the session: {error}")),
        }
        true
    }

    /// As `claim_restorations`, for a rejection whose news came while the store attached again: `next`, the
    /// Session it now follows, names the submission and holds the turn it restored.
    pub(super) fn claim_missed_restorations(&mut self, next: &Session) {
        let held = self.replica.session();
        let submission = next.live().preparation_submission();
        if held.id() == next.id()
            && submission != held.live().preparation_submission()
            && submission.is_some_and(|id| self.submissions.contains(&id))
            && !next.live().preparation_failures().is_empty()
        {
            let added: Vec<TurnId> = pending_ids(next)
                .filter(|id| !pending_ids(held).any(|held| held == *id))
                .collect();
            self.entitled.extend(added);
        }
    }
}

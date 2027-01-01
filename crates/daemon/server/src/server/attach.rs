//! What `attach` starts a Client from: a snapshot of the root, the list of its Subagents, and the
//! `Follow` that streams what comes next. Each Subagent's Session arrives in its own message, when
//! the Client asks for it with `subagent`.
//!
//! The answer is always a snapshot. Live Changes are never logged, so lines alone would miss a
//! Mode or Config change, an Error, a failed preparation, and any child that started and finished
//! while the Client was away. Live state rides in the snapshot as Live Changes, except a running
//! tool's progress: that exists only as a Live Delta, so it is sent right after the response,
//! before any update.

use super::follow::Follow;
use super::read::take_start;
use crate::sessions::Attached;
use miso_client::{
    ListedState, ListedSubagent, RpcError, ServerError, ServerResult, Snapshot, progress,
};
use miso_core::session_log::Seq;
use miso_core::types::{ResultAttribution, Session, Turn};
use miso_session::{Attachment, ChildSession, FeedHandle, Start};

/// Starts a follow of the Session `attached` holds, from a snapshot of it and the list of its
/// Subagents.
pub(super) async fn attach(attached: &Attached) -> Result<(ServerResult, Follow), RpcError> {
    let feed = attached.feed();
    let children = feed.children();
    // Read before and after the snapshot: one the root imports in between is in the first, one
    // that starts in between is in the second, and any later one is announced.
    let before = children.sessions();
    let (root, seq, session) = attach_snapshot(&feed).await?;
    let mut known = children.sessions();
    for child in before {
        if !known.iter().any(|c| c.session.id() == child.session.id()) {
            known.push(child);
        }
    }
    let mut follow = Follow::new(root.session_id, children, attached.store());
    for update in progress(&session, seq) {
        follow.send(root.session_id, update);
    }
    let listed = list_subagents(&session, &known);
    follow.listed(
        listed
            .iter()
            .map(|listed| (listed.session_id, listed.assignment_number)),
    );
    follow.watch(root);
    let result = ServerResult::Snapshot(Box::new(Snapshot {
        sandbox: Some(attached.sandbox_status()),
        ..Snapshot::of(seq, *session, listed)
    }));
    Ok((result, follow))
}

/// The Subagents the root `session` has: each one known from a `Delegated Result` in its turns,
/// then each of `known` that the turns do not name yet. One of `known` on a later Assignment than
/// its result takes the result's place.
fn list_subagents(session: &Session, known: &[ChildSession]) -> Vec<ListedSubagent> {
    let mut listed: Vec<ListedSubagent> = latest_results(session)
        .into_iter()
        .map(ListedSubagent::from_result)
        .collect();
    for child in known {
        let Some(mut entry) = ListedSubagent::of(&child.session) else {
            tracing::warn!(child_id = %child.session.id(), "the root has a child that is not a Subagent");
            continue;
        };
        // Ended but not imported: its usage is not in the root's totals yet, so it is listed as
        // running, and the import and `ChildEnded` follow.
        if let Some(run) = child.session.delegation()
            && child.followed
            && run.is_settled()
        {
            entry.state = ListedState::Running {
                usage: child.session.assignment_usage().unwrap_or_default(),
            };
        }
        match listed.iter_mut().find(|l| l.session_id == entry.session_id) {
            Some(imported) if imported.assignment_number < entry.assignment_number => {
                *imported = entry;
            }
            Some(_) => {}
            None => listed.push(entry),
        }
    }
    listed
}

/// The latest `Delegated Result` of each Subagent the root's turns hold, in the order its turns
/// give them.
fn latest_results(session: &Session) -> Vec<&ResultAttribution> {
    let mut latest: Vec<&ResultAttribution> = Vec::new();
    for turn in session.turns() {
        let Turn::DelegatedResult(result) = &**turn else {
            continue;
        };
        let attribution = result.attribution();
        match latest
            .iter_mut()
            .find(|known| known.child_session_id == attribution.child_session_id)
        {
            Some(known) if known.assignment_number <= attribution.assignment_number => {
                *known = attribution;
            }
            Some(_) => {}
            None => latest.push(attribution),
        }
    }
    latest
}

/// Starts a client on `feed` from a snapshot, with the feed to read from there.
pub(super) async fn attach_snapshot(
    feed: &FeedHandle,
) -> Result<(Attachment, Seq, Box<Session>), RpcError> {
    let mut attachment = feed.attach(None).await.map_err(io)?;
    // A feed attached with no seq always starts from a snapshot.
    match take_start(&mut attachment) {
        Start::Snapshot { seq, session } => Ok((attachment, seq, session)),
        Start::Events(_) => Err(io("a feed attached with no seq started from lines")),
    }
}

/// A store or log failure, which the Client sees as the store failing.
pub(super) fn io(error: impl std::fmt::Display) -> RpcError {
    tracing::warn!(%error, "attach could not read the Session");
    RpcError::Server(ServerError::Io {
        message: "the Session store failed".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::types::{
        AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, RunOutcome,
        apply_certain_decider, apply_decider,
    };
    use uuid::Uuid;

    fn child_of(root: &Session, label: &str) -> Session {
        let settings = CallSettings {
            model: "openai/gpt-a".parse().unwrap(),
            ..CallSettings::default()
        };
        Session::delegated(
            settings,
            DelegationMetadata::new(
                root.id(),
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "look".into(),
                },
                label.into(),
            ),
        )
    }

    fn settle(child: &mut Session, response: &str) {
        let outcome = RunOutcome::Completed {
            response: response.into(),
        };
        apply_decider(child, |s| s.settle_delegation(outcome)).unwrap();
    }

    #[test]
    fn the_list_names_every_subagent_once_with_its_latest_outcome() {
        let mut root = Session::new();
        let mut imported = child_of(&root, "imported");
        settle(&mut imported, "first");
        apply_certain_decider(&mut root, |s| s.import_child_result(&imported));
        let mut again = child_of(&root, "again");
        settle(&mut again, "first");
        apply_certain_decider(&mut root, |s| s.import_child_result(&again));
        apply_decider(&mut again, |s| s.open_assignment()).unwrap();
        let mut pending = child_of(&root, "pending");
        settle(&mut pending, "done");
        let running = child_of(&root, "running");
        let known = |session: &Session, followed| ChildSession {
            session: session.clone(),
            followed,
        };

        let listed = list_subagents(
            &root,
            &[
                // Imported, and read before the root took it: listed from the result.
                known(&imported, true),
                known(&again, true),
                known(&pending, true),
                known(&running, false),
            ],
        );

        let ids: Vec<Uuid> = listed.iter().map(|l| l.session_id).collect();
        assert_eq!(ids, [imported.id(), again.id(), pending.id(), running.id()]);
        assert!(matches!(listed[0].state, ListedState::Ended { .. }));
        assert_eq!(listed[1].assignment_number, 1);
        // A running one, and one ended but not imported, still count their own usage.
        for entry in &listed[1..] {
            assert!(
                matches!(entry.state, ListedState::Running { .. }),
                "{entry:?}"
            );
        }
    }
}

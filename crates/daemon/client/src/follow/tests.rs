//! The order `Follow` applies what the Daemon sends: a prompt settles only once every piece of a
//! commit is in, an error that follows an interrupt is the prompt's failure, and a Snapshot that
//! replaces lines the Client missed matches the open prompt by its text.

use std::collections::HashSet;

use uuid::Uuid;

use super::*;
use crate::feed_commit;
use crate::protocol::{ChildSnapshot, Snapshot};
use miso_core::protocol::{AgentError, RequestId};
use miso_core::provider::types::{PauseReason, ProviderPause};
use miso_core::session_log::Seq;
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, InterruptCause, LiveChange,
    RunOutcome, Session, TurnId, UserMessage,
};

/// A root Session as the Daemon writes it, and the Client following it one commit at a time.
struct Scene {
    /// The Session as the Daemon has it: what the next commit is a draft of.
    daemon: Session,
    /// The seq of the last line the Daemon wrote.
    seq: Seq,
    follow: Follow,
}

impl Scene {
    fn new() -> Self {
        Self::of(Session::default())
    }

    /// A Daemon writing `session`, and a Client following it as it is now: the two sides of the
    /// same Session, so that what the Daemon writes next continues it.
    fn of(session: Session) -> Self {
        Self {
            follow: Follow::new(Replicas::new(Snapshot::of(0, session.clone(), Vec::new()))),
            daemon: session,
            seq: 0,
        }
    }

    /// Sends a prompt as this Client, before its request leaves.
    fn begin(&mut self, text: &str) -> RequestId {
        let id = Uuid::new_v4();
        self.follow.begin(id, text);
        id
    }

    /// What the Daemon's Feed sends for `steps`: the lines in pieces around the deltas the draft
    /// streamed, the last line of the commit carrying `end`. `steps`' lines carry `request`.
    fn commit(
        &mut self,
        request: Option<RequestId>,
        steps: impl FnOnce(&mut SessionDraft),
    ) -> Vec<Update> {
        feed_commit(&mut self.daemon, &mut self.seq, request, steps)
    }

    /// Sends one update of the root's feed.
    fn apply(&mut self, update: Update) {
        self.follow
            .apply(self.daemon.id(), update)
            .expect("an update of the root's own feed folds");
    }

    /// Sends every update of one commit, as the Feed does.
    fn send(&mut self, request: Option<RequestId>, steps: impl FnOnce(&mut SessionDraft)) {
        let updates = self.commit(request, steps);
        for update in updates {
            self.apply(update);
        }
    }

    /// Streams `delta` into the Daemon's Session and sends it, as the Feed does.
    fn stream(&mut self, delta: miso_core::types::event::LiveDelta) {
        self.daemon = self.daemon.stream(&delta).expect("a delta applies");
        let after_seq = self.seq;
        self.apply(Update::Delta { after_seq, delta });
    }

    /// The prompts that have ended by now.
    fn answers(&mut self) -> Vec<(RequestId, Answer)> {
        self.follow.settle(Replicas::subagents_unfinished)
    }

    /// The loop queues a User Turn typed by `request`, still Pending.
    fn type_in(&mut self, request: Option<RequestId>, text: &str) -> TurnId {
        let mut turn = None;
        self.send(request, |draft| {
            turn = draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
                .ok();
        });
        turn.expect("the turn is pending")
    }

    /// The loop takes `turn` up: Ready and selected, then Done.
    fn take_up(&mut self, turn: TurnId) {
        self.send(None, |draft| {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap();
            draft.apply_certain_decider(|s| s.select_ready_user_turns());
        });
        self.send(None, |draft| {
            draft
                .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
                .unwrap();
        });
    }

    /// The Assistant Turn starts and streams `text`, which are deltas and no line.
    fn start_reply(&mut self, text: &str) {
        let started = self.daemon.start_assistant_turn().unwrap();
        self.stream(started);
        let text = self.daemon.response_text_delta(text).unwrap();
        self.stream(text);
    }
}

#[test]
fn a_prompt_settles_only_after_the_last_piece_of_a_split_commit() {
    let mut scene = Scene::new();
    let id = scene.begin("go");
    let turn = scene.type_in(Some(id), "go");
    // The loop takes the turn up and its reply streams.
    scene.send(None, |draft| {
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
    });
    scene.start_reply("done");
    assert!(scene.answers().is_empty(), "the reply is still streaming");

    // The loop makes no such commit today, but the Feed would split one like this: the first
    // piece leaves the Session settled, a live change follows, and only the last line has `end`.
    let updates = scene.commit(None, |draft| {
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
        draft.emit(LiveChange::Mode("plan".into()));
        draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
    });
    let Ok([first, live, last]) = <[Update; 3]>::try_from(updates) else {
        panic!("the commit is lines, a live change, then a line");
    };
    scene.apply(first);
    assert!(
        scene.answers().is_empty(),
        "the rest of the commit is still on its way"
    );
    scene.apply(live);
    assert!(
        scene.answers().is_empty(),
        "a live change does not end the commit"
    );
    scene.apply(last);
    assert_eq!(scene.answers(), [(id, Answer::Finished)]);
}

#[test]
fn a_prompt_is_held_while_the_lines_that_took_it_up_have_no_reply_yet() {
    let mut scene = Scene::new();
    let id = scene.begin("go");
    let turn = scene.type_in(Some(id), "go");

    // The loop takes the turn up: the lines show the turn Done, and the Assistant Turn they
    // promise starts in a delta of the same commit, which has not come yet.
    scene.send(None, |draft| {
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
    });

    assert!(
        scene.answers().is_empty(),
        "the lines alone look settled, but the reply they promised has not started"
    );
}

#[test]
fn an_error_that_follows_an_interrupt_is_the_prompts_failure() {
    let mut scene = Scene::new();
    let id = scene.begin("go");
    let turn = scene.type_in(Some(id), "go");
    scene.take_up(turn);
    scene.start_reply("thinking");

    // The stream fails: the turn is interrupted, and the reason comes in the next update.
    scene.send(None, |draft| {
        draft
            .apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::ProviderFailure));
    });
    assert!(
        scene.answers().is_empty(),
        "the prompt waits for the reason of the interrupt"
    );

    let after_seq = scene.seq;
    scene
        .follow
        .apply(
            Uuid::new_v4(),
            Update::Live {
                after_seq,
                change: LiveChange::Error(Some(AgentError::Other("another session broke".into()))),
            },
        )
        .expect("a feed nobody announced is ignored");
    assert!(
        scene.answers().is_empty(),
        "another Session's error is not the prompt's"
    );

    let error = AgentError::Other("the stream broke".into());
    let after_seq = scene.seq;
    scene.apply(Update::Live {
        after_seq,
        change: LiveChange::Error(Some(error.clone())),
    });

    assert_eq!(scene.answers(), [(id, Answer::Failed(error.to_string()))]);
}

#[test]
fn a_snapshot_that_replaces_missed_lines_matches_the_open_prompt_by_its_text() {
    // One Session, followed by a Client and written by the Daemon.
    let mut scene = Scene::of(Session::default());
    let mut daemon = Scene::of(scene.daemon.clone());
    let id = scene.begin("fix the build");
    // The Daemon takes a turn from someone else, then ours, and answers ours, while the Client
    // follows none of it: no line comes. The other turn's item is new to the Client too.
    let theirs = daemon.type_in(Some(Uuid::new_v4()), "theirs");
    daemon.take_up(theirs);
    let ours = daemon.type_in(Some(Uuid::new_v4()), "fix the build");
    daemon.take_up(ours);
    daemon.start_reply("done");
    daemon.send(None, |draft| {
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    let snapshot = Snapshot::of(daemon.seq, daemon.daemon.clone(), Vec::new());

    scene.follow.resnapshot(snapshot);

    assert_eq!(
        scene.answers(),
        [(id, Answer::Finished)],
        "our prompt is matched to the item with its own text"
    );
    assert_eq!(
        scene.follow.ours(),
        &HashSet::from([UserKey {
            turn: ours,
            index: 0
        }]),
        "only the item of the matching text is claimed"
    );
}

#[test]
fn a_session_with_a_queued_turn_or_an_open_reply_is_busy() {
    let mut scene = Scene::new();
    assert!(!scene.follow.is_busy(), "nothing has been sent");
    let turn = scene.type_in(None, "theirs");
    assert!(scene.follow.is_busy(), "the turn is Pending");
    scene.send(None, |draft| {
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
    });
    assert!(
        scene.follow.is_busy(),
        "a turn a failed call left Ready waits for the next prompt"
    );
    scene.send(None, |draft| {
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
    });
    scene.start_reply("done");
    assert!(scene.follow.is_busy(), "the reply is streaming");
    scene.send(None, |draft| {
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    assert!(!scene.follow.is_busy(), "everything has settled");
}

/// An idle root holding one Delegated Result of `outcome`, imported and not yet read.
fn with_result(outcome: RunOutcome) -> SessionDraft {
    let root = Session::default();
    let mut child = SessionDraft::new(Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "general".into(),
        ),
    ));
    child
        .apply_decider(|s| s.settle_delegation(outcome))
        .unwrap();
    let mut root = SessionDraft::new(root);
    root.apply_certain_decider(|s| s.import_child_result(child.session()));
    root
}

#[test]
fn a_result_waiting_for_a_call_is_not_busy_and_one_being_sent_is() {
    let text = String::new;
    for outcome in [
        RunOutcome::Completed { response: text() },
        RunOutcome::Failed {
            error: "boom".into(),
            incomplete_response: text(),
        },
        RunOutcome::Interrupted {
            incomplete_response: text(),
        },
    ] {
        let mut root = with_result(outcome.clone());
        assert!(
            !Scene::of(root.session().clone()).follow.is_busy(),
            "{outcome:?}"
        );
        root.apply_certain_decider(|s| s.select_child_results());
        assert!(
            Scene::of(root.into_parts().0).follow.is_busy(),
            "{outcome:?}"
        );
    }
}

/// What a Client reads of `snapshot`.
fn received(snapshot: &Snapshot) -> Snapshot {
    serde_json::from_str(&serde_json::to_string(snapshot).unwrap()).unwrap()
}

#[test]
fn a_client_that_attaches_during_a_wait_sees_it_until_a_snapshot_has_none() {
    let pause = ProviderPause {
        reason: PauseReason::RateLimited,
        retry_at: chrono::Utc::now(),
    };
    let waiting = LiveChange::ProviderPause(Some(pause));
    let root = Session::default();
    let child = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "call".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            "Inspector".into(),
        ),
    );
    let snapshot = |root: &Session, _child: &Session| {
        let listed = miso_core::test_support::child_with_outcome(root, "general", None);
        received(&Snapshot::of(
            0,
            root.clone(),
            vec![miso_client_listed(&listed)],
        ))
    };
    let loaded = |child: &Session| ChildSnapshot::of(child.id(), 1, child.clone(), child.live());
    let waits = |replicas: &Replicas| {
        let child = replicas.subagents().next().expect("the Subagent");
        (
            replicas.root().live().provider_pause(),
            child.session.live().provider_pause(),
        )
    };

    let mut replicas = Replicas::new(snapshot(
        &root.apply_live(&waiting),
        &child.apply_live(&waiting),
    ));
    replicas.load(loaded(&child.apply_live(&waiting)));
    assert_eq!(waits(&replicas), (Some(pause), Some(pause)));

    replicas.reattach(snapshot(&root, &child));
    replicas.load(loaded(&child));
    assert_eq!(waits(&replicas), (None, None));
}

/// `child` as the attach list names it.
fn miso_client_listed(child: &Session) -> crate::protocol::ListedSubagent {
    crate::protocol::ListedSubagent::of(child).expect("a Subagent")
}

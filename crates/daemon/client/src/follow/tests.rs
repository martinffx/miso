//! The order `Follow` applies what the Daemon sends: a prompt settles only once every piece of a
//! commit is in, an error that follows an interrupt is the prompt's failure, and a Snapshot that
//! replaces lines the Client missed matches the open prompt by its text.

use chrono::Utc;
use uuid::Uuid;

use super::*;
use miso_core::protocol::{AgentError, RequestId};
use miso_core::session_log::{LogLine, Seq};
use miso_core::types::event::{DraftDelta, DraftUpdate, SessionDraft};
use miso_core::types::{InterruptCause, LiveChange, Session, TurnId, UserMessage};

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
        let (replicas, prompts) = self.follow.split();
        prompts.begin(id, text, replicas.root());
        id
    }

    /// What the Daemon's Feed sends for `steps`: the lines in pieces around the deltas the draft
    /// streamed, the last line of the commit carrying `end`. `steps`' lines carry `request`.
    fn commit(
        &mut self,
        request: Option<RequestId>,
        steps: impl FnOnce(&mut SessionDraft),
    ) -> Vec<Update> {
        let mut draft = SessionDraft::new(self.daemon.clone());
        steps(&mut draft);
        let (after, events, deltas) = draft.into_parts();
        let last = events.len().saturating_sub(1);
        let lines: Vec<LogLine> = events
            .into_iter()
            .enumerate()
            .map(|(index, event)| LogLine {
                seq: self.seq + 1 + index as Seq,
                at: Utc::now(),
                request_id: request,
                event,
                end: index == last,
            })
            .collect();
        let mut out = Vec::new();
        let mut sent = 0;
        for DraftDelta {
            after_events,
            update,
        } in deltas
        {
            let upto = after_events.min(lines.len());
            if upto > sent {
                out.push(Update::Committed {
                    lines: lines[sent..upto].to_vec(),
                });
                sent = upto;
            }
            let after_seq = self.seq + sent as Seq;
            out.push(match update {
                DraftUpdate::Delta(delta) => Update::Delta { after_seq, delta },
                DraftUpdate::Live(change) => Update::Live { after_seq, change },
            });
        }
        if sent < lines.len() {
            out.push(Update::Committed {
                lines: lines[sent..].to_vec(),
            });
        }
        self.seq += lines.len() as Seq;
        self.daemon = after;
        out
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
        let (replicas, prompts) = self.follow.split();
        prompts.settle(replicas.root(), || replicas.subagents_unfinished())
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

    // The commit that ends the reply is sent in two pieces: the first leaves the Session settled,
    // and only the last carries `end`.
    let mut updates = scene.commit(None, |draft| {
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    let [Update::Committed { lines }] = updates.as_mut_slice() else {
        panic!("the commit is one piece of lines: {updates:?}");
    };
    let last = lines.pop().expect("the commit has lines");
    assert!(last.end, "the last line of the commit ends it");
    let rest = LogLine { end: true, ..last };
    scene.apply(Update::Committed {
        lines: lines.clone(),
    });
    assert!(
        scene.answers().is_empty(),
        "the Session looks settled, but the rest of the commit is still on its way"
    );

    scene.apply(Update::Committed { lines: vec![rest] });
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
    // Only the item with our text is ours; the other turn's item is left to whoever sent it.
    let (replicas, prompts) = scene.follow.split();
    let claimed: Vec<bool> = replicas
        .root()
        .turns()
        .iter()
        .filter(|turn| turn.as_user().is_some())
        .map(|turn| {
            let key = UserKey {
                turn: turn.id(),
                index: 0,
            };
            prompts.ours().contains(&key)
        })
        .collect();
    assert_eq!(
        claimed,
        [false, true],
        "only the item of the matching text is claimed"
    );
}

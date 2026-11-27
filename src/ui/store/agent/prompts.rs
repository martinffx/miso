//! The Agent Store's prompts slice: what waits on the user, in the order each Waiting Session
//! first waited, and what the Session does not state: the decisions and replies already sent, the
//! questions declined with nobody to hear it, and the failure text of a question the Agent did
//! not apply (including one the UI makes when the Agent is gone). Gated steps update it when the
//! prompts or the prompt failures moved; the new-Session step clears it.

use super::{AgentState, AgentStore, agent_gone};
use crate::agent::protocol::{Command, Decision, QuestionId, QuestionResponse};
use crate::agent::question::QuestionReply;
use crate::agent::types::{ItemId, PromptFailure, PromptKey};
use crate::ui::realm::prompts::{ItemState, Owner, PromptHead, PromptQueue, waiting_sessions};
use std::collections::HashMap;
use std::sync::Arc;

/// What the Agent Store knows of the prompts.
#[derive(Debug, Clone, Default)]
pub(super) struct Prompts {
    queue: PromptQueue,
    /// A question was declined with the Agent gone: nothing shows until a new Session, so a
    /// later session's prompt cannot take the keys and Ctrl-C reaches exit.
    silenced: bool,
    /// The failure text of each question the Agent did not apply, until it is sent again.
    failures: HashMap<ItemId, String>,
    /// The prompt failures already offered, by prompt. Not reset by a new Session: an entry the
    /// new root does not list is dropped on the next offer.
    reported: HashMap<PromptKey, Arc<PromptFailure>>,
}

impl Prompts {
    fn head(&self) -> Option<PromptHead> {
        (!self.silenced).then(|| self.queue.head()).flatten()
    }

    fn sessions_waiting(&self) -> usize {
        if self.silenced {
            0
        } else {
            self.queue.sessions_waiting()
        }
    }
}

/// What became of a reply to a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplyOutcome {
    /// It is not the open question on screen: nothing happened.
    Refused,
    /// It reached the Agent and is marked sent.
    Sent,
    /// The question was declined with the Agent gone: it is hidden, silently.
    Dismissed,
    /// It could not reach the Agent: the question is offered again with the channel-closed error,
    /// and hidden too when the reply declined it.
    Failed { declined: bool },
}

/// Selector: the Waiting Session to prompt for, with each item marked sent or open.
pub(crate) fn prompt_head(state: &AgentState) -> Option<PromptHead> {
    state.prompts.head()
}

/// Selector: how many Waiting Sessions have something to show.
pub(crate) fn sessions_waiting(state: &AgentState) -> usize {
    state.prompts.sessions_waiting()
}

/// Selector: why the Agent did not apply the reply to question `id`, until it is sent again.
pub(crate) fn question_failure(state: &AgentState, id: ItemId) -> Option<&str> {
    state.prompts.failures.get(&id).map(String::as_str)
}

impl AgentStore {
    /// Reads what waits from the pinned root and its children. Idempotent.
    pub(crate) fn observe_prompts(&mut self) {
        let AgentState { root, prompts, .. } = &mut self.state;
        let waiting = root
            .as_ref()
            .map(|root| {
                waiting_sessions(root, root.live().children().iter().map(|(_, child)| child))
            })
            .unwrap_or_default();
        prompts.queue.observe(waiting);
        let queue = &prompts.queue;
        prompts.failures.retain(|id, _| queue.lists(*id));
    }

    /// Forgets every waiting prompt, sent mark, dismissal and failure, as a new Session starts.
    pub(crate) fn clear_prompts(&mut self) {
        let reported = std::mem::take(&mut self.state.prompts.reported);
        self.state.prompts = Prompts {
            reported,
            ..Prompts::default()
        };
    }

    /// The prompt failures of the pinned root and its children not offered before, each applied:
    /// a rejected decision or a failed reply is no longer sent, and a failed reply keeps its
    /// text. The root's refusal of a child's approval and the child's own rejection can name the
    /// same prompt; the root's entry wins. An entry is offered once, when its pointer differs
    /// from the one handled, so frames that see it again or skip versions neither repeat nor lose
    /// it.
    pub(crate) fn take_prompt_failures(&mut self) -> Vec<(PromptKey, Arc<PromptFailure>)> {
        let AgentState { root, prompts, .. } = &mut self.state;
        let Some(root) = root.as_ref() else {
            return Vec::new();
        };
        let live = root.live();
        let mut offered = HashMap::new();
        for (key, failure) in live.prompt_failures().iter().chain(
            live.children()
                .iter()
                .flat_map(|(_, child)| child.live().prompt_failures().iter()),
        ) {
            offered.entry(*key).or_insert(failure);
        }
        prompts.reported.retain(|key, _| offered.contains_key(key));
        let mut fresh = Vec::new();
        for (key, failure) in offered {
            if prompts
                .reported
                .get(&key)
                .is_some_and(|handled| Arc::ptr_eq(handled, failure))
            {
                continue;
            }
            prompts.reported.insert(key, Arc::clone(failure));
            prompts.queue.reject(key.tool_item_id);
            if let PromptFailure::Question(error) = &**failure {
                prompts.failures.insert(key.tool_item_id, error.to_string());
            }
            fresh.push((key, Arc::clone(failure)));
        }
        fresh
    }

    /// Sends the user's `decision` for call `id`, scoped to the session that owns the head, and
    /// marks it sent. Refused (false) unless `id` is an open call of the head, or when the Agent
    /// cannot be reached.
    pub(crate) fn decide(&mut self, id: ItemId, decision: Decision) -> bool {
        let Some(head) = self.state.prompts.head() else {
            return false;
        };
        let open = head
            .calls
            .iter()
            .any(|(call, state)| call.tool_item_id == id && *state == ItemState::Open);
        if !open {
            return false;
        }
        let command = scoped_to(
            head.owner,
            Command::ToolApproval {
                tool_item_id: id,
                decision,
            },
        );
        let sent = self.dispatch(command);
        if sent {
            self.state.prompts.queue.mark_sent(id);
        }
        sent
    }

    /// Sends the user's reply to the question on screen. Only the open question the head shows
    /// takes a reply. Declined with the Agent gone, it hides silently; otherwise a reply that
    /// cannot be sent offers the question again.
    pub(crate) fn reply(&mut self, response: QuestionResponse) -> ReplyOutcome {
        let id = response.id;
        let open = self.state.prompts.head().is_some_and(|head| {
            head.shown_question()
                .is_some_and(|(question, state)| question.id == id && *state == ItemState::Open)
        });
        if !open {
            return ReplyOutcome::Refused;
        }
        let declined = matches!(response.reply, QuestionReply::Declined {});
        if agent_gone(&self.state) && declined {
            self.state.prompts.silenced = true;
            return ReplyOutcome::Dismissed;
        }
        if self.dispatch(Command::QuestionResponse(response)) {
            self.state.prompts.queue.mark_sent(id.tool_item_id);
            self.state.prompts.failures.remove(&id.tool_item_id);
            return ReplyOutcome::Sent;
        }
        self.fail_question(id, super::AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
        self.state.prompts.silenced |= declined;
        ReplyOutcome::Failed { declined }
    }

    /// Offers question `id` again with `error`: it is no longer sent.
    pub(crate) fn fail_question(&mut self, id: QuestionId, error: &str) {
        self.state.prompts.queue.reject(id.tool_item_id);
        self.state
            .prompts
            .failures
            .insert(id.tool_item_id, error.to_owned());
    }
}

/// Wraps `command` so it reaches the loop of the session that owns the prompt.
fn scoped_to(owner: Owner, command: Command) -> Command {
    let (Owner::Root(session_id) | Owner::Child(session_id)) = owner;
    Command::SessionCommand {
        session_id,
        command: Box::new(command),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::AgentError;
    use crate::agent::protocol::DecisionRejection;
    use crate::agent::types::Session;
    use crate::agent::types::{apply_certain_decider, apply_decider, apply_start_assistant_turn};
    use crate::ui::store::test_support::LiveFixture;
    use tokio::sync::mpsc::UnboundedReceiver;
    use uuid::Uuid;

    const QUESTION_INPUT: &str =
        r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

    fn store() -> (AgentStore, UnboundedReceiver<Command>, LiveFixture) {
        let fixture = LiveFixture::new();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        store.pin_root();
        (store, rx, fixture)
    }

    fn gate_request() -> crate::tool::GateRequest {
        crate::tool::GateRequest {
            arguments: serde_json::json!({"command": "pwd"}),
            approval: Some(crate::tool::ApprovalRequest {
                shell: None,
                title: "Run shell command".into(),
                details: serde_json::json!({"command": "pwd"}),
            }),
            exclusive_resource: None,
        }
    }

    /// A session whose response is complete with `calls` calls waiting for approval.
    fn approving(calls: usize) -> (Session, Vec<ItemId>) {
        let mut session = Session::default();
        apply_start_assistant_turn(&mut session).unwrap();
        let ids = (0..calls)
            .map(|index| {
                let id = apply_decider(&mut session, |s| {
                    s.append_provider_tool_call(
                        format!("fc_{index}"),
                        format!("call_{index}"),
                        "shell",
                        r#"{"command":"pwd"}"#,
                    )
                })
                .unwrap();
                apply_decider(&mut session, |s| {
                    s.prepare_provider_tool(id, gate_request())
                })
                .unwrap();
                id
            })
            .collect();
        assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
        (session, ids)
    }

    /// A session whose response is complete with `questions` asked questions.
    fn asking(questions: usize) -> (Session, Vec<ItemId>) {
        let mut session = Session::default();
        apply_start_assistant_turn(&mut session).unwrap();
        let ids = (0..questions)
            .map(|index| {
                let id = apply_decider(&mut session, |s| {
                    s.append_provider_tool_call(
                        format!("fq_{index}"),
                        format!("call_q{index}"),
                        "question",
                        QUESTION_INPUT,
                    )
                })
                .unwrap();
                apply_decider(&mut session, |s| s.ask_provider_question(id)).unwrap();
                id
            })
            .collect();
        assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
        (session, ids)
    }

    /// Plays the Agent: publishes `root` with each of `children` listed, then has `store` pin it
    /// and read what waits. Reports whether the head or the chip count moved.
    fn publish(
        fixture: &mut LiveFixture,
        store: &mut AgentStore,
        root: &Session,
        children: &[&Session],
    ) -> bool {
        let waiting =
            |store: &AgentStore| (prompt_head(store.state()), sessions_waiting(store.state()));
        let before = waiting(store);
        fixture.live.edit_for_test(|live| {
            *live = root.clone();
            for child in children {
                live.live_mut().put_child((*child).clone());
            }
        });
        store.pin_root();
        store.observe_prompts();
        waiting(store) != before
    }

    /// The head's items as `(id, state)`: calls first, then questions.
    fn head_items(store: &AgentStore) -> Option<(Owner, Vec<(ItemId, ItemState)>)> {
        prompt_head(store.state()).map(|head| {
            let items = head
                .calls
                .iter()
                .map(|(call, state)| (call.tool_item_id, *state))
                .chain(
                    head.questions
                        .iter()
                        .map(|(question, state)| (question.id.tool_item_id, *state)),
                )
                .collect();
            (head.owner, items)
        })
    }

    fn approve() -> Decision {
        Decision::Approve { note: None }
    }

    fn deny() -> Decision {
        Decision::Deny { note: None }
    }

    fn answer(session: &Session, id: ItemId, reply: QuestionReply) -> QuestionResponse {
        QuestionResponse {
            id: QuestionId {
                session_id: session.id(),
                tool_item_id: id,
            },
            reply,
        }
    }

    #[test]
    fn the_head_is_the_session_that_waited_first_and_survives_a_republish() {
        let (mut store, _rx, mut fixture) = store();
        let (child, child_ids) = approving(1);
        assert!(publish(
            &mut fixture,
            &mut store,
            &Session::default(),
            &[&child]
        ));
        assert_eq!(sessions_waiting(store.state()), 1);

        // The root joins later and queues behind the child.
        let (mut root, root_ids) = approving(1);
        root.set_id_for_test(fixture.live.session().id());
        assert!(publish(&mut fixture, &mut store, &root, &[&child]));
        assert_eq!(sessions_waiting(store.state()), 2);
        assert_eq!(
            head_items(&store),
            Some((
                Owner::Child(child.id()),
                vec![(child_ids[0], ItemState::Open)]
            ))
        );

        // Nothing moved: no change is reported.
        assert!(!publish(&mut fixture, &mut store, &root, &[&child]));

        // The child is done: the root takes over.
        assert!(publish(&mut fixture, &mut store, &root, &[]));
        assert_eq!(
            head_items(&store),
            Some((Owner::Root(root.id()), vec![(root_ids[0], ItemState::Open)]))
        );
    }

    #[test]
    fn a_sent_decision_hides_the_call_at_once_and_a_rejection_reopens_it() {
        let (mut store, mut rx, mut fixture) = store();
        let (mut root, ids) = approving(2);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);

        assert!(store.decide(ids[0], approve()));
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: root.id(),
                command: Box::new(Command::ToolApproval {
                    tool_item_id: ids[0],
                    decision: approve()
                })
            }
        );
        assert_eq!(
            head_items(&store).unwrap().1,
            vec![(ids[0], ItemState::Sent), (ids[1], ItemState::Open)]
        );

        // The Agent refuses the decision: only that call is open again, and it is reported once.
        fixture.live.edit_for_test(|live| {
            live.live_mut().fail_prompt(
                PromptKey {
                    session_id: root.id(),
                    tool_item_id: ids[0],
                },
                PromptFailure::Decision(DecisionRejection::NotWaiting),
            )
        });
        store.pin_root();
        assert_eq!(store.take_prompt_failures().len(), 1);
        assert!(store.take_prompt_failures().is_empty());
        assert_eq!(
            head_items(&store).unwrap().1,
            vec![(ids[0], ItemState::Open), (ids[1], ItemState::Open)]
        );
    }

    #[test]
    fn a_sent_mark_goes_when_the_session_stops_listing_the_call() {
        let (mut store, _rx, mut fixture) = store();
        let (mut root, ids) = approving(2);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        store.decide(ids[0], approve());

        apply_decider(&mut root, |s| {
            s.approve_provider_tool(ids[0], crate::agent::types::Approver::Manual { note: None })
        })
        .unwrap();
        publish(&mut fixture, &mut store, &root, &[]);

        assert_eq!(
            head_items(&store).unwrap().1,
            vec![(ids[1], ItemState::Open)]
        );
    }

    #[test]
    fn decide_is_refused_for_a_closed_call_a_stranger_and_an_empty_queue() {
        let (mut store, mut rx, mut fixture) = store();
        assert!(!store.decide(Uuid::new_v4(), approve()));

        let (mut root, ids) = approving(2);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        assert!(store.decide(ids[0], approve()));
        rx.try_recv().unwrap();

        // Already sent, not listed, and sent again are all refused, sending nothing.
        assert!(!store.decide(ids[0], deny()));
        assert!(!store.decide(Uuid::new_v4(), deny()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn decide_is_refused_for_a_call_of_a_session_that_is_not_the_head() {
        let (mut store, mut rx, mut fixture) = store();
        let (child, child_ids) = approving(1);
        let (mut root, root_ids) = approving(1);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &Session::default(), &[&child]);
        publish(&mut fixture, &mut store, &root, &[&child]);

        assert!(!store.decide(root_ids[0], approve()));
        assert!(rx.try_recv().is_err());

        // The head's own call is scoped to the child that owns it.
        assert!(store.decide(child_ids[0], deny()));
        let Command::SessionCommand { session_id, .. } = rx.try_recv().unwrap() else {
            panic!("a child's decision is scoped to the child");
        };
        assert_eq!(session_id, child.id());
    }

    #[test]
    fn decide_to_a_gone_agent_marks_nothing_sent() {
        let (mut store, rx, mut fixture) = store();
        let (mut root, ids) = approving(1);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        drop(rx);

        assert!(!store.decide(ids[0], approve()));
        assert_eq!(
            head_items(&store).unwrap().1,
            vec![(ids[0], ItemState::Open)]
        );
    }

    #[test]
    fn a_reply_is_sent_only_for_the_open_question_on_screen() {
        let (mut store, mut rx, mut fixture) = store();
        let (mut root, ids) = asking(2);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        let reply = || QuestionReply::Answered {
            answers: Default::default(),
        };

        // The second question is not the one on screen.
        assert_eq!(
            store.reply(answer(&root, ids[1], reply())),
            ReplyOutcome::Refused
        );
        assert_eq!(
            store.reply(answer(&root, Uuid::new_v4(), reply())),
            ReplyOutcome::Refused
        );
        assert!(rx.try_recv().is_err());

        assert_eq!(
            store.reply(answer(&root, ids[0], reply())),
            ReplyOutcome::Sent
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            Command::QuestionResponse(_)
        ));
        // Sent, so it is no longer the open one; the next question is shown.
        assert_eq!(
            store.reply(answer(&root, ids[0], reply())),
            ReplyOutcome::Refused
        );
        let head = prompt_head(store.state()).unwrap();
        let (shown, state) = head.shown_question().unwrap();
        assert_eq!((shown.id.tool_item_id, *state), (ids[1], ItemState::Open));
    }

    #[test]
    fn a_reply_that_cannot_be_sent_offers_the_question_again_with_the_error() {
        let (mut store, rx, mut fixture) = store();
        let (mut root, ids) = asking(1);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        drop(rx);

        let outcome = store.reply(answer(
            &root,
            ids[0],
            QuestionReply::Answered {
                answers: Default::default(),
            },
        ));

        assert_eq!(outcome, ReplyOutcome::Failed { declined: false });
        assert_eq!(
            question_failure(store.state(), ids[0]),
            Some(super::super::AGENT_COMMAND_CHANNEL_CLOSED_ERROR)
        );
        assert_eq!(
            head_items(&store).unwrap().1,
            vec![(ids[0], ItemState::Open)]
        );
    }

    #[test]
    fn a_question_failure_in_the_session_clears_the_sent_mark_and_keeps_its_text() {
        let (mut store, _rx, mut fixture) = store();
        let (mut root, ids) = asking(1);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        let sent = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));
        assert_eq!(sent, ReplyOutcome::Sent);

        fixture.live.edit_for_test(|live| {
            live.live_mut().fail_prompt(
                PromptKey {
                    session_id: root.id(),
                    tool_item_id: ids[0],
                },
                PromptFailure::Question(AgentError::Other("save failed".into())),
            )
        });
        store.pin_root();
        assert_eq!(store.take_prompt_failures().len(), 1);

        assert_eq!(
            head_items(&store).unwrap().1,
            vec![(ids[0], ItemState::Open)]
        );
        assert!(question_failure(store.state(), ids[0]).is_some());

        // Sending the answer again drops the text.
        store.reply(answer(&root, ids[0], QuestionReply::Declined {}));
        assert_eq!(question_failure(store.state(), ids[0]), None);
    }

    #[test]
    fn a_question_declined_with_the_agent_gone_stays_hidden_until_a_new_session() {
        let (mut store, rx, mut fixture) = store();
        let (mut root, ids) = asking(1);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        drop(rx);
        // The first send finds the Agent gone.
        store.dispatch(Command::Cancel);
        assert!(agent_gone(store.state()));

        let outcome = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));

        assert_eq!(outcome, ReplyOutcome::Dismissed);
        assert_eq!(prompt_head(store.state()), None);
        assert_eq!(sessions_waiting(store.state()), 0);
        // A republish that still lists the question does not bring it back.
        publish(&mut fixture, &mut store, &root, &[]);
        assert_eq!(prompt_head(store.state()), None);

        store.clear_prompts();
        assert!(publish(&mut fixture, &mut store, &root, &[]));
        assert!(prompt_head(store.state()).is_some());
    }

    #[test]
    fn declining_with_the_agent_gone_hides_every_waiting_session_until_a_new_session() {
        let (mut store, rx, mut fixture) = store();
        let (mut root, ids) = asking(2);
        root.set_id_for_test(fixture.live.session().id());
        let (child, _) = approving(1);
        publish(&mut fixture, &mut store, &root, &[&child]);
        drop(rx);
        store.dispatch(Command::Cancel);

        let outcome = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));

        // Neither the root's other question nor the child's approval behind it takes over.
        assert_eq!(outcome, ReplyOutcome::Dismissed);
        assert_eq!(prompt_head(store.state()), None);
        assert_eq!(sessions_waiting(store.state()), 0);
        publish(&mut fixture, &mut store, &root, &[&child]);
        assert_eq!(prompt_head(store.state()), None);

        store.clear_prompts();
        publish(&mut fixture, &mut store, &root, &[&child]);
        assert_eq!(sessions_waiting(store.state()), 2);
    }

    #[test]
    fn a_declined_reply_that_fails_to_send_hides_the_question_and_says_why() {
        let (mut store, rx, mut fixture) = store();
        let (mut root, ids) = asking(1);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        drop(rx);

        let outcome = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));

        assert_eq!(outcome, ReplyOutcome::Failed { declined: true });
        assert_eq!(prompt_head(store.state()), None);
        assert!(question_failure(store.state(), ids[0]).is_some());
    }

    #[test]
    fn a_new_session_forgets_the_queue_and_the_sent_marks() {
        let (mut store, _rx, mut fixture) = store();
        let (mut root, ids) = approving(1);
        root.set_id_for_test(fixture.live.session().id());
        publish(&mut fixture, &mut store, &root, &[]);
        store.decide(ids[0], approve());

        store.clear_prompts();

        assert_eq!(prompt_head(store.state()), None);
        assert_eq!(sessions_waiting(store.state()), 0);
        publish(&mut fixture, &mut store, &root, &[]);
        assert_eq!(
            head_items(&store).unwrap().1,
            vec![(ids[0], ItemState::Open)]
        );
    }

    #[test]
    fn a_prompt_failure_is_offered_once_by_pointer_and_again_when_it_is_replaced() {
        let (mut store, _rx, mut fixture) = store();
        let key = PromptKey {
            session_id: fixture.live.session().id(),
            tool_item_id: Uuid::new_v4(),
        };
        let fail = |fixture: &mut LiveFixture, reason| {
            fixture.live.edit_for_test(|live| {
                live.live_mut()
                    .fail_prompt(key, PromptFailure::Decision(reason))
            })
        };
        fail(&mut fixture, DecisionRejection::NotWaiting);
        store.pin_root();
        assert_eq!(store.take_prompt_failures().len(), 1);
        assert!(store.take_prompt_failures().is_empty());

        fail(&mut fixture, DecisionRejection::NotWaiting);
        store.pin_root();
        assert_eq!(store.take_prompt_failures().len(), 1);
    }

    #[test]
    fn a_child_failure_is_offered_and_the_roots_entry_wins_for_the_same_prompt() {
        let (mut store, _rx, mut fixture) = store();
        let mut child = Session::default();
        let key = PromptKey {
            session_id: child.id(),
            tool_item_id: Uuid::new_v4(),
        };
        child
            .live_mut()
            .fail_prompt(key, PromptFailure::Decision(DecisionRejection::NotWaiting));
        fixture.live.edit_for_test(|live| {
            live.live_mut().put_child(child.clone());
        });
        store.pin_root();
        let fresh = store.take_prompt_failures();
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].0, key);

        fixture.live.edit_for_test(|live| {
            live.live_mut().fail_prompt(
                key,
                PromptFailure::Decision(DecisionRejection::AlreadyDecided),
            )
        });
        store.pin_root();
        let fresh = store.take_prompt_failures();
        assert_eq!(fresh.len(), 1);
        assert_eq!(
            *fresh[0].1,
            PromptFailure::Decision(DecisionRejection::AlreadyDecided)
        );
    }

    #[test]
    fn a_prompt_failure_that_leaves_and_returns_is_offered_again() {
        let (mut store, _rx, mut fixture) = store();
        let key = PromptKey {
            session_id: fixture.live.session().id(),
            tool_item_id: Uuid::new_v4(),
        };
        let with_failure = fixture.live.session().clone();
        fixture.live.edit_for_test(|live| {
            live.live_mut().fail_prompt(
                key,
                PromptFailure::Decision(DecisionRejection::RulesRefused),
            )
        });
        store.pin_root();
        let failing = fixture.live.session().clone();
        assert_eq!(store.take_prompt_failures().len(), 1);

        fixture
            .live
            .edit_for_test(|live| *live = with_failure.clone());
        store.pin_root();
        assert!(store.take_prompt_failures().is_empty());
        fixture.live.edit_for_test(|live| *live = failing.clone());
        store.pin_root();
        assert_eq!(store.take_prompt_failures().len(), 1);
    }
}

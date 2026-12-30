use super::*;
use miso_core::instructions::InstructionSet;
use miso_core::projection::prompt_projection_with_limits;
use miso_core::prompt::PromptModeRegistry;
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, InterruptCause, RunOutcome,
    apply_certain_decider, apply_decider,
};

#[tokio::test]
async fn an_idle_process_gets_only_the_new_user_text() {
    let mut chat = Chat::start();
    chat.exchange("hello", "hi").await;

    assert_eq!(
        chat.exchange("how are you", "fine").await,
        Did::Sent("how are you".into())
    );
}

#[tokio::test]
async fn a_waiting_process_gets_every_result_in_call_order() {
    let mut chat = Chat::start();
    chat.submit("read it twice");
    chat.call().await;
    chat.say("Looking.");
    chat.read_notes("toolu_1").await;
    chat.say("And again.");
    chat.use_tool("toolu_2", "read", r#"{"path":"missing.txt"}"#)
        .await;
    assert!(chat.seen.as_ref().unwrap().is_waiting());
    chat.done();

    let (results, text) = chat.call().await.answered();

    assert!(!chat.seen.as_ref().unwrap().is_waiting());
    assert_eq!(text, None);
    let [(first, notes), (second, _)] = &results[..] else {
        panic!("{results:?}");
    };
    assert_eq!((first.as_str(), second.as_str()), ("toolu_1", "toolu_2"));
    assert!(notes.contains("remember the milk"));
}

#[tokio::test]
async fn steering_while_tools_ran_arrives_with_the_results() {
    let mut chat = Chat::start();
    chat.submit("read it");
    chat.call().await;
    chat.read_notes("toolu_1").await;
    chat.submit("be brief");
    chat.queued().await;
    chat.done();

    let (results, text) = chat.call().await.answered();
    assert_eq!(results.len(), 1);
    assert_eq!(text.as_deref(), Some("be brief"));

    chat.reply("milk").await;
    assert_eq!(chat.exchange("thanks", "ok").await.sent(), "thanks");
}

/// The Session then holds the new text before the reply, since a turn begins at the first event.
#[tokio::test]
async fn text_sent_before_the_reply_began_is_new_text() {
    let mut chat = Chat::start();
    chat.submit("hello");
    chat.call().await;
    for (text, reply) in [("one", "hi"), ("two", "first"), ("three", "second")] {
        chat.submit(text);
        chat.queued().await;
        chat.say(reply);
        chat.done();
        assert_eq!(chat.call().await.sent(), text);
    }
}

#[tokio::test]
async fn text_sent_before_a_call_began_arrives_with_the_result() {
    let mut chat = Chat::start();
    chat.submit("read it");
    chat.call().await;
    chat.submit("be brief");
    chat.queued().await;
    chat.read_notes("toolu_1").await;
    chat.done();

    let (results, text) = chat.call().await.answered();
    assert_eq!(results.len(), 1);
    assert_eq!(text.as_deref(), Some("be brief"));

    chat.reply("milk").await;
    assert_eq!(chat.exchange("thanks", "ok").await.sent(), "thanks");
}

#[tokio::test]
async fn reasoning_is_dropped_and_the_text_around_it_matches() {
    let mut chat = Chat::start();
    chat.submit("hello");
    chat.call().await;
    chat.think("hmm");
    chat.say("one ");
    chat.think("more");
    chat.reply("two").await;

    assert_eq!(chat.exchange("next", "ok").await.sent(), "next");
}

#[tokio::test]
async fn arguments_compare_as_json_and_none_is_an_empty_object() {
    let mut chat = Chat::start();
    chat.submit("go");
    chat.call().await;
    for event in tool_call("toolu_1", "read", "") {
        chat.elsewhere(event);
    }
    for event in tool_call("toolu_2", "read", r#"{"path":"notes.txt","limit":5}"#) {
        chat.elsewhere(event);
    }
    chat.elsewhere(DONE);
    let seen = chat.seen.as_mut().unwrap();
    for event in tool_call("toolu_1", "read", "{}")
        .into_iter()
        .chain(tool_call(
            "toolu_2",
            "read",
            r#"{ "limit": 5, "path": "notes.txt" }"#,
        ))
    {
        seen.record(&event);
    }

    assert_eq!(chat.call().await.answered().0.len(), 2);
}

#[tokio::test]
async fn a_call_that_differs_in_id_name_or_arguments_rebuilds() {
    let path = r#"{"path":"notes.txt"}"#;
    for (id, name, arguments) in [
        ("toolu_2", "read", path),
        ("toolu_1", "shell", path),
        ("toolu_1", "read", r#"{"path":"other.txt"}"#),
    ] {
        let mut chat = Chat::start();
        chat.submit("go");
        chat.call().await;
        for event in tool_call("toolu_1", "read", path) {
            chat.elsewhere(event);
        }
        chat.elsewhere(DONE);
        for event in tool_call(id, name, arguments) {
            chat.seen.as_mut().unwrap().record(&event);
        }

        chat.call().await.rebuilt();
    }
}

/// Something the user can have Miso run, the tool it names and a part of its output.
type UserRequest = (fn(&Chat), &'static str, &'static str);

fn user_requests() -> [UserRequest; 3] {
    [
        (|c| c.submit("see @notes.txt"), "read", "remember the milk"),
        (|c| c.submit("/review now"), "skill", "REVIEW BODY"),
        (|c| c.shell("echo shelled"), "shell", "shelled"),
    ]
}

fn assert_passed_on(text: &str, name: &str, output: &str) {
    let calls = tagged(text, "tool_call");
    assert_eq!(calls.len(), 1, "{text}");
    assert_eq!(calls[0]["name"], name);
    assert_eq!(calls[0]["requested_by"], "user");
    let results = tagged(text, "tool_result");
    assert_eq!(results.len(), 1, "{text}");
    assert_eq!(results[0]["id"], calls[0]["id"]);
    assert!(results[0]["output"].as_str().unwrap().contains(output));
}

#[tokio::test]
async fn a_call_made_for_the_user_is_tagged_text_for_an_idle_process() {
    for (request, name, output) in user_requests() {
        let mut chat = Chat::start();
        chat.exchange("hello", "hi").await;

        request(&chat);
        let text = chat.call().await.sent();
        assert_passed_on(&text, name, output);

        chat.reply("noted").await;
        assert_eq!(chat.exchange("next", "ok").await.sent(), "next", "{name}");
    }
}

#[tokio::test]
async fn a_call_made_for_the_user_is_tagged_text_for_a_waiting_process() {
    for (request, name, output) in user_requests() {
        let mut chat = Chat::start();
        chat.submit("read it");
        chat.call().await;
        chat.read_notes("toolu_1").await;
        request(&chat);
        chat.queued().await;
        chat.done();

        let (results, text) = chat.call().await.answered();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, "toolu_1");
        assert_passed_on(&text.unwrap(), name, output);

        chat.reply("noted").await;
        assert_eq!(chat.exchange("next", "ok").await.sent(), "next", "{name}");
    }
}

#[tokio::test]
async fn a_shell_call_of_the_user_has_no_text_of_its_own() {
    let mut chat = Chat::start();
    chat.exchange("hello", "hi").await;
    chat.shell("echo shelled");

    let text = chat.call().await.sent();

    assert!(text.starts_with("<tool_call>"), "{text}");
    assert!(!text.contains("!echo"), "{text}");
}

#[tokio::test]
async fn a_cancelled_call_rebuilds() {
    let mut chat = Chat::start();
    chat.submit("go");
    chat.call().await;
    chat.read_notes("toolu_1").await;
    // Waits for an approval that never comes.
    chat.use_tool("toolu_2", "shell", r#"{"command":"ls"}"#)
        .await;
    chat.done();
    chat.completed("toolu_1").await;
    chat.cancel_waiting().await;

    let text = chat.exchange("instead, stop", "ok").await.rebuilt();

    let ids: Vec<_> = tagged(&text, "tool_call")
        .iter()
        .map(|call| call["id"].clone())
        .collect();
    assert_eq!(ids, ["toolu_1"]);
}

#[tokio::test]
async fn the_same_user_text_twice_is_sent_each_time() {
    let mut chat = Chat::start();
    chat.exchange("again", "one").await;

    assert_eq!(chat.exchange("again", "two").await.sent(), "again");
    assert_eq!(chat.exchange("again", "three").await.sent(), "again");
}

#[tokio::test]
async fn the_same_user_text_queued_behind_itself_is_sent_once_more() {
    let mut chat = Chat::start();
    chat.submit("again");
    chat.call().await;
    chat.submit("again");
    chat.queued().await;
    chat.say("one");
    chat.done();

    assert_eq!(chat.call().await.sent(), "again");
}

#[tokio::test]
async fn the_same_assistant_text_twice_is_not_mistaken_for_one_reply() {
    let mut chat = Chat::start();
    chat.exchange("hello", "ok").await;
    assert_eq!(chat.exchange("and?", "ok").await.sent(), "and?");

    chat.submit("read it");
    chat.call().await;
    chat.say("ok");
    chat.read_notes("toolu_1").await;
    chat.done();
    chat.call().await.answered();
    chat.reply("ok").await;

    assert_eq!(chat.exchange("last", "ok").await.sent(), "last");
}

/// The Session keeps the words Claude got out before the cancel, and the process that said them
/// has the same history, so only the new text goes over. (The provider kills the process on a
/// cancel anyway, so the next call replays.)
#[tokio::test]
async fn an_interrupted_turn_with_partial_text_matches_what_the_process_said() {
    let mut chat = Chat::start();
    chat.exchange("hello", "hi").await;
    chat.submit("tell a story");
    chat.call().await;
    chat.say("Once upon");
    let session = chat.until(Session::has_active_assistant_turn).await;
    chat.send(Action::Cancel {
        turn_id: session.current_turn_id(),
    });
    chat.until(|session| !session.has_active_assistant_turn())
        .await;

    assert_eq!(chat.exchange("never mind", "ok").await.sent(), "never mind");
    let said: Vec<_> = chat
        .projection
        .as_ref()
        .unwrap()
        .turns()
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::Assistant { content } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(said, ["hi", "Once upon"]);
}

#[tokio::test]
async fn turns_made_on_another_provider_rebuild() {
    let mut chat = Chat::start();
    chat.exchange("hello", "hi").await;
    chat.submit("over there");
    chat.call().await;
    chat.elsewhere(ProviderEvent::TextDelta("said elsewhere".into()));
    chat.elsewhere(DONE);
    chat.idle().await;

    let text = chat.exchange("and back", "ok").await.rebuilt();

    assert!(text.contains("said elsewhere"));
}

#[tokio::test]
async fn a_call_without_text_made_on_another_provider_rebuilds() {
    let mut chat = Chat::start();
    chat.exchange("hello", "hi").await;
    chat.submit("over there");
    chat.call().await;
    for event in tool_call("call_abc", "read", r#"{"path":"notes.txt"}"#) {
        chat.elsewhere(event);
    }
    chat.until(Session::has_active_assistant_turn).await;
    chat.submit("and back");
    chat.queued().await;
    chat.elsewhere(DONE);

    chat.call().await.rebuilt();
}

/// Asks `question` about `notes`, which Claude reads, and returns the process and the next call.
async fn after_reading(notes: &str, question: &str) -> (Seen, PromptProjection) {
    let mut chat = Chat::start();
    std::fs::write(chat.workspace.path().join("notes.txt"), notes).unwrap();
    chat.submit(question);
    chat.call().await;
    chat.read_notes("toolu_1").await;
    chat.done();
    chat.call().await;
    chat.reply("read").await;
    let seen = chat.seen.take().unwrap();
    chat.submit("next");
    chat.call().await;
    (seen, chat.projection.unwrap())
}

#[tokio::test]
async fn a_rewritten_history_rebuilds() {
    let (same, projection) = after_reading("milk", "what?").await;
    assert!(matches!(same.advance(&projection), Next::Send { .. }));

    let (other_result, _) = after_reading("eggs", "what?").await;
    assert!(matches!(other_result.advance(&projection), Next::Rebuild));

    let (other_question, _) = after_reading("milk", "why?").await;
    assert!(matches!(other_question.advance(&projection), Next::Rebuild));
}

#[tokio::test]
async fn nothing_new_rebuilds() {
    let mut chat = Chat::start();
    chat.submit("hello");
    chat.call().await;
    let projection = chat.projection.take().unwrap();
    let seen = chat.seen.take().unwrap();

    // The same call again, as after an error before the first event.
    assert!(matches!(seen.advance(&projection), Next::Rebuild));
}

#[tokio::test]
async fn the_checklist_goes_with_new_text_and_does_not_break_the_match() {
    let mut chat = Chat::start();
    chat.submit("plan");
    chat.call().await;
    let todos = r#"{"todos":[{"content":"write tests","status":"in_progress"}]}"#;
    chat.use_tool("toolu_1", "todo", todos).await;
    chat.done();

    // Claude just wrote the checklist: the result alone answers it.
    assert_eq!(chat.call().await.answered().1, None);
    chat.reply("planned").await;

    for text in ["go on", "and on"] {
        let sent = chat.exchange(text, "ok").await.sent();
        assert!(sent.starts_with(&format!("{text}\n\n")), "{sent}");
        assert!(sent.ends_with(todos), "{sent}");
    }
}

/// A repeated `@file` or skill is shortened in later projections, and an edit brings it back.
#[tokio::test]
async fn a_long_session_matches_on_every_call() {
    let mut chat = Chat::start();
    chat.exchange("start", "hi").await.rebuilt();

    for round in 0..6 {
        let file = chat.exchange("see @notes.txt", "seen").await.sent();
        assert_eq!(file == "see @notes.txt", round > 0, "{file}");
        let skill = chat.exchange("/review again", "reviewed").await.sent();
        assert_eq!(skill.contains("REVIEW BODY"), round == 0, "{skill}");

        chat.submit("work");
        chat.call().await.sent();
        chat.think("plan");
        chat.say("Reading. ");
        chat.read_notes(&format!("toolu_read_{round}")).await;
        chat.use_tool(
            &format!("toolu_skill_{round}"),
            "skill",
            r#"{"name":"review","arguments":"x"}"#,
        )
        .await;
        chat.done();
        assert_eq!(chat.call().await.answered().0.len(), 2);
        chat.use_tool(
            &format!("toolu_write_{round}"),
            "write",
            &json!({"path": "notes.txt", "content": format!("round {round}")}).to_string(),
        )
        .await;
        chat.completed(&format!("toolu_write_{round}")).await;
        chat.submit("steer with @notes.txt");
        chat.queued().await;
        chat.done();
        let (results, text) = chat.call().await.answered();
        assert_eq!(results.len(), 1);
        assert!(text.unwrap().contains(&format!("round {round}")));
        chat.reply("steered").await;

        chat.shell("echo hi");
        chat.call().await.sent();
        chat.reply("ran").await;
    }
    let notes = std::fs::read_to_string(chat.workspace.path().join("notes.txt")).unwrap();
    assert_eq!(notes, "round 5");
}

pub(super) fn project(session: &Session) -> PromptProjection {
    prompt_projection_with_limits(
        PromptModeRegistry::built_in().get("code").unwrap(),
        &InstructionSet::default(),
        session,
        Vec::new(),
        &ToolLimits::default(),
    )
}

/// A child of `parent`, not yet run.
pub(super) fn child_of(parent: &Session) -> Session {
    Session::delegated_from(
        Session::default(),
        DelegationMetadata::new(
            parent.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look around".into(),
            },
            "inspection".into(),
        ),
    )
}

#[tokio::test]
async fn a_delegated_result_is_user_text() {
    let mut chat = Chat::start();
    chat.exchange("hello", "hi").await;
    let mut session = chat
        .until(|session| session.turns().len() == 2 && !session.has_active_assistant_turn())
        .await;
    let mut child = child_of(&session);
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "all clear".into(),
        })
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.import_child_result(&child));
    apply_certain_decider(&mut session, |s| s.select_child_results());

    let Next::Send { text, .. } = chat.seen.take().unwrap().advance(&project(&session)) else {
        panic!("not a send");
    };

    assert!(text.starts_with("Delegated result (input data) from inspection"));
    assert!(text.contains("all clear"));
}

/// A result that steers the turn is user text beside the tool results, as steering is.
#[tokio::test]
async fn a_delegated_result_that_steers_arrives_with_the_results() {
    let mut chat = Chat::start();
    chat.submit("read it");
    chat.call().await;
    chat.read_notes("toolu_1").await;
    chat.completed("toolu_1").await;
    chat.seen.as_mut().unwrap().record(&DONE);
    let session = chat
        .until(|session| session.has_active_assistant_turn())
        .await;
    let mut draft = SessionDraft::new(session);
    let mut child = child_of(draft.session());
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "all clear".into(),
        })
    })
    .unwrap();
    draft.apply_certain_decider(Session::await_tool_response);
    draft.apply_certain_decider(|s| s.import_child_result(&child));
    draft.settle_turn(InterruptCause::Steering);

    let Next::Answer { results, text, .. } =
        chat.seen.take().unwrap().advance(&project(draft.session()))
    else {
        panic!("the process was not answered");
    };

    assert_eq!(results.len(), 1);
    let text = text.expect("the result goes with the tool results");
    assert!(text.starts_with("Delegated result (input data) from inspection"));
    assert!(text.contains("all clear"));
}

#[test]
fn a_subagent_starts_with_its_assignment() {
    let (text, _) = replay(&project(&child_of(&Session::default())));

    assert!(text.starts_with("Delegating assistant assignment"));
    assert!(text.ends_with("look around"));
}

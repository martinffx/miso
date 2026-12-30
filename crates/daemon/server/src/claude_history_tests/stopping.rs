//! Replies that were cut off: by a cancel, an error or a crash. A provider error is not a stop.

use super::matching::{child_of, project};
use super::*;
use miso_core::protocol::Decision;
use miso_core::provider::types::ProviderError;
use miso_core::types::{RunOutcome, UserMessage, apply_certain_decider, apply_decider};

const COMMAND: &str = r#"{"command":"sleep 30"}"#;

/// The history in a replay, and what follows it.
fn split(replay: &str) -> (&str, &str) {
    let (_, rest) = replay.split_once("\n<miso_history>\n").expect("a history");
    rest.split_once("\n</miso_history>\n\n").unwrap()
}

/// Claude asks to run `COMMAND`, which waits for approval.
async fn ask_to_run(chat: &mut Chat, id: &str) {
    chat.use_tool(id, "shell", COMMAND).await;
    chat.done();
    chat.until(|session| !session.awaiting_approvals().is_empty())
        .await;
}

async fn run(chat: &mut Chat, id: &str) {
    ask_to_run(chat, id).await;
    let session = chat
        .until(|session| !session.awaiting_approvals().is_empty())
        .await;
    let tool_item_id = session.awaiting_approvals()[0].id();
    chat.send(Action::ToolApproval {
        tool_item_id,
        decision: Decision::Approve { note: None },
    });
    chat.until(|session| session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Running))
        .await;
}

/// Cancels the reply that is streaming.
async fn cancel_streaming(chat: &Chat) {
    let session = chat.until(Session::has_active_assistant_turn).await;
    chat.send(Action::Cancel {
        turn_id: session.current_turn_id(),
    });
    chat.until(|session| !session.has_active_assistant_turn())
        .await;
}

/// The one stopped reply in `history` lists only the shell call, with what became of it.
fn assert_stopped_the_command(history: &str) {
    let [stopped] = &tagged(history, "stopped_reply")[..] else {
        panic!("{history}");
    };
    let calls = stopped["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1, "{history}");
    assert_eq!(calls[0]["name"], "shell");
    assert_eq!(calls[0]["arguments"], json!({"command": "sleep 30"}));
    assert!(!calls[0]["output"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn a_stopped_call_is_history_and_only_the_next_message_is_new() {
    for case in ["running", "awaiting approval", "one completed"] {
        let mut chat = Chat::start();
        chat.submit("do the long thing");
        chat.call().await;
        match case {
            "running" => run(&mut chat, "toolu_1").await,
            "awaiting approval" => ask_to_run(&mut chat, "toolu_1").await,
            _ => {
                chat.read_notes("toolu_0").await;
                ask_to_run(&mut chat, "toolu_1").await;
                chat.completed("toolu_0").await;
            }
        }
        chat.cancel_waiting().await;

        let text = chat.exchange("What is 2+2?", "4").await.rebuilt();

        let (history, new) = split(&text);
        assert_eq!(new, "What is 2+2?", "{case}");
        assert_eq!(tagged(history, "user"), ["do the long thing"], "{case}");
        assert_stopped_the_command(history);
        let completed = tagged(history, "tool_call");
        assert_eq!(completed.len(), usize::from(case == "one completed"));
    }
}

#[tokio::test]
async fn a_reply_stopped_while_thinking_is_history() {
    for thought in [false, true] {
        let mut chat = Chat::start();
        chat.submit("do the long thing");
        chat.call().await;
        if thought {
            chat.think("hmm");
        } else {
            chat.emit(ProviderEvent::ReasoningStarted { provider_id: None });
        }
        cancel_streaming(&chat).await;

        let text = chat.exchange("What is 2+2?", "4").await.rebuilt();

        let (history, new) = split(&text);
        assert_eq!(new, "What is 2+2?");
        assert_eq!(tagged(history, "user"), ["do the long thing"]);
        assert_eq!(tagged(history, "stopped_reply"), [json!({"calls": []})]);
    }
}

/// The Session holds such a message before the reply, since a turn begins at the first event.
#[tokio::test]
async fn a_message_queued_before_the_stopped_reply_began_is_new() {
    for partial in [Some("Once upon"), None] {
        let mut chat = Chat::start();
        chat.submit("tell a story");
        chat.call().await;
        chat.submit("make it short");
        chat.queued().await;
        match partial {
            Some(text) => chat.say(text),
            None => chat.think("hmm"),
        }
        cancel_streaming(&chat).await;
        // As in the provider: a cancel kills the process.
        chat.seen = None;

        let text = chat.call().await.rebuilt();

        let (history, new) = split(&text);
        assert_eq!(new, "make it short");
        assert_eq!(tagged(history, "user"), ["tell a story"]);
        assert_eq!(tagged(history, "assistant").len(), partial.iter().count());
        let stopped = tagged(history, "stopped_reply");
        assert_eq!(stopped.len(), usize::from(partial.is_none()));
    }
}

#[tokio::test]
async fn every_message_a_call_submits_is_new() {
    let mut chat = Chat::start();
    chat.submit("hello");
    chat.call().await;
    chat.submit("see @notes.txt");
    chat.queued().await;
    chat.shell("echo shelled");
    chat.queued().await;
    chat.submit("and last");
    chat.queued().await;
    // The reply then stands after all of them.
    chat.say("hi");
    chat.done();
    chat.seen = None;

    let text = chat.call().await.rebuilt();

    let (history, new) = split(&text);
    assert_eq!(tagged(history, "user"), ["hello"]);
    assert_eq!(tagged(history, "assistant"), ["hi"]);
    assert!(tagged(history, "tool_call").is_empty(), "{history}");
    assert!(new.starts_with("see @notes.txt\n\n"), "{new}");
    assert!(new.ends_with("\n\nand last"), "{new}");
    let results = tagged(new, "tool_result");
    assert_eq!(results.len(), 2, "{new}");
    let holds = |index: usize, output| results[index]["output"].as_str().unwrap().contains(output);
    assert!(holds(0, "remember the milk") && holds(1, "shelled"));

    chat.reply("noted").await;
    assert_eq!(chat.exchange("next", "ok").await.sent(), "next");
}

#[tokio::test]
async fn a_delegated_result_a_call_submits_is_new_after_a_stopped_reply() {
    let mut chat = Chat::start();
    chat.submit("look around");
    chat.call().await;
    ask_to_run(&mut chat, "toolu_1").await;
    chat.cancel_waiting().await;
    let mut session = chat.idle().await;
    let mut child = child_of(&session);
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "all clear".into(),
        })
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.import_child_result(&child));
    apply_certain_decider(&mut session, |s| s.select_child_results());

    let (text, _) = replay(&project(&session));

    let (history, new) = split(&text);
    assert_stopped_the_command(history);
    assert!(new.starts_with("Delegated result (input data)"), "{new}");
}

#[tokio::test]
async fn a_message_and_a_delegated_result_submitted_together_are_both_new() {
    let mut chat = Chat::start();
    chat.submit("look around");
    chat.call().await;
    ask_to_run(&mut chat, "toolu_1").await;
    chat.cancel_waiting().await;
    let mut session = chat.idle().await;
    let mut child = child_of(&session);
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "all clear".into(),
        })
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.import_child_result(&child));
    apply_certain_decider(&mut session, |s| s.select_child_results());
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("and check the tests"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap();
    apply_certain_decider(&mut session, |s| s.select_ready_user_turns());

    let (text, _) = replay(&project(&session));

    let (history, new) = split(&text);
    assert_stopped_the_command(history);
    assert!(!history.contains("all clear"), "{history}");
    assert!(new.contains("all clear"), "{new}");
    assert!(new.ends_with("and check the tests"), "{new}");
}

#[tokio::test]
async fn a_turn_ended_by_steering_has_no_stopped_reply() {
    let mut chat = Chat::start();
    chat.submit("read it");
    chat.call().await;
    chat.read_notes("toolu_1").await;
    chat.submit("be brief");
    chat.queued().await;
    chat.done();
    chat.seen = None;

    let text = chat.call().await.rebuilt();

    let (history, new) = split(&text);
    assert_eq!(new, "be brief");
    assert_eq!(tagged(history, "tool_result").len(), 1);
    assert!(tagged(history, "stopped_reply").is_empty(), "{history}");
}

#[tokio::test]
async fn a_process_matches_after_a_stopped_reply() {
    for queued_before in [false, true] {
        let mut chat = Chat::start();
        chat.submit("do the long thing");
        chat.call().await;
        if queued_before {
            chat.submit("What is 2+2?");
            chat.queued().await;
        }
        ask_to_run(&mut chat, "toolu_1").await;
        chat.cancel_waiting().await;
        if !queued_before {
            chat.submit("What is 2+2?");
        }
        assert_eq!(split(&chat.call().await.rebuilt()).1, "What is 2+2?");
        chat.read_notes("toolu_2").await;
        chat.done();

        let (results, text) = chat.call().await.answered();
        assert_eq!((results.len(), text), (1, None));
        chat.reply("4").await;
        assert_eq!(chat.exchange("next", "ok").await.sent(), "next");

        // A later stopped reply is one this process has not seen.
        chat.submit("again");
        chat.call().await.sent();
        ask_to_run(&mut chat, "toolu_3").await;
        chat.cancel_waiting().await;
        let text = chat.exchange("never mind", "ok").await.rebuilt();
        assert_eq!(
            tagged(&text, "stopped_reply").len(),
            2,
            "{queued_before} {text}"
        );
    }
}

#[tokio::test]
async fn an_errored_turn_then_try_again() {
    let mut chat = Chat::start();
    chat.submit("do the long thing");
    chat.call().await;
    chat.emit(ProviderEvent::ReasoningStarted { provider_id: None });
    chat.until(Session::has_active_assistant_turn).await;
    chat.emit(ProviderEvent::Error(ProviderError::Api {
        message: "overloaded".into(),
        status_code: None,
        error_code: None,
        refusal: None,
    }));
    chat.idle().await;

    // The user stopped nothing, so the turn leaves no stopped reply and the process still matches.
    assert_eq!(chat.exchange("try again", "done").await.sent(), "try again");

    chat.seen = None;
    let text = chat.exchange("and again", "done").await.rebuilt();
    let (history, new) = split(&text);
    assert_eq!(new, "and again");
    assert_eq!(tagged(history, "user"), ["do the long thing", "try again"]);
    assert!(tagged(history, "stopped_reply").is_empty(), "{history}");
}

#[tokio::test]
async fn a_recovered_turn_names_what_was_running() {
    let mut chat = Chat::start();
    chat.submit("do the long thing");
    chat.call().await;
    run(&mut chat, "toolu_1").await;
    let mut chat = chat.crash_and_resume().await;

    let (text, _) = replay(&project(&chat.idle().await));
    let (history, new) = split(&text);
    assert_eq!(new, CONTINUE);
    assert_stopped_the_command(history);

    let text = chat.exchange("continue", "done").await.rebuilt();
    let (history, new) = split(&text);
    assert_eq!(new, "continue");
    assert_eq!(tagged(history, "user"), ["do the long thing"]);
    assert_stopped_the_command(history);
}

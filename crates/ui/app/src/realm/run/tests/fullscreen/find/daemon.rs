//! Fullscreen Mode: find asking the Daemon to search the whole Session Log.

use super::*;
use miso_client::{ClientCall, FindParams, ServerMessage, ServerResult};
use miso_core::find::{Found, Match, Pattern, Query, TurnMatches};
use miso_core::protocol::RequestId;
use miso_ui_store::agent::remote::fake::FakeConnection;
use miso_ui_store::test_support::answered;
use std::time::Duration;

const PAUSE: Duration = Duration::from_millis(150);

fn wire(harness: &UiHarness) -> FakeConnection {
    harness.model.publisher.as_ref().unwrap().wire.clone()
}

/// The `find` calls sent, oldest first.
fn asked(harness: &UiHarness) -> Vec<(RequestId, FindParams)> {
    let sent = wire(harness).sent();
    sent.into_iter()
        .filter_map(|message| match message.call {
            ClientCall::Find(params) => Some((message.id, params)),
            _ => None,
        })
        .collect()
}

/// Lets `pause` pass and runs the frame's Tick and a frame.
fn wait(harness: &mut UiHarness, pause: Duration) -> String {
    harness.advance(pause);
    harness.tick();
    harness.frame()
}

fn answer(harness: &mut UiHarness, id: RequestId, found: Found) -> String {
    wire(harness).arrive(answered(id, ServerResult::Found(found)));
    harness.frame();
    wait(harness, Duration::ZERO)
}

/// What the Daemon finds of `query` in the root as it is now.
fn found(harness: &UiHarness, query: &str) -> Found {
    let session = harness.model.publisher.as_ref().unwrap().live.session();
    let pattern = Pattern::new(&Query::try_from(query.to_string()).unwrap());
    let turns: Vec<_> = session
        .turns()
        .iter()
        .map(|turn| TurnMatches::of(turn, &pattern))
        .collect();
    Found::of(turns.iter().map(|turn| (turn.id(), turn)))
}

/// A finished read in the quiet Transcript, which shows neither the call nor its output.
fn quiet_with_read() -> UiHarness {
    let fake = FakeClock::new();
    let mut harness = UiHarness::build_with(
        FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        },
        fake.clock(),
        |mut opts| {
            opts.selection_metadata.verbosity = miso_core::view_state::Verbosity::Quiet;
            opts
        },
    );
    harness.fake_clock = Some(fake);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(verbosity::tool_turn("hidden needle"));
    harness.root(root);
    harness
}

/// `found`, and one match in a turn older than any the UI holds.
fn and_an_older_one(mut found: Found) -> Found {
    found.total += 1;
    found.matches.push(Match {
        turn_id: uuid::Uuid::new_v4(),
        item_id: Some(uuid::Uuid::new_v4()),
        occurrence: 0,
    });
    found
}

#[test]
fn typing_sends_one_request_after_the_pause_and_an_older_answer_is_ignored() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "need");
    wait(&mut harness, PAUSE - Duration::from_millis(1));
    assert!(asked(&harness).is_empty());
    assert_eq!(count(&harness), "3/3", "the loaded turns show at once");

    wait(&mut harness, Duration::from_millis(1));
    wait(&mut harness, PAUSE);
    let first = asked(&harness);
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0].1.query,
        Query::try_from("need".to_string()).unwrap()
    );
    assert_eq!(first[0].1.session_id, harness.root.unwrap());
    assert_eq!(count(&harness), "3/3…");

    typed(&mut harness, "le");
    wait(&mut harness, PAUSE);
    let both = asked(&harness);
    assert_eq!(both.len(), 2);

    let older = and_an_older_one(and_an_older_one(found(&harness, "need")));
    answer(&mut harness, first[0].0, older);
    assert_eq!(count(&harness), "3/3…", "{}", harness.last_frame());

    let newer = and_an_older_one(found(&harness, "needle"));
    answer(&mut harness, both[1].0, newer);
    assert_eq!(count(&harness), "4/4", "{}", harness.last_frame());
    assert_eq!(current(&harness), "line 38 needle");
    ctrl(&mut harness, 'p');
    assert_eq!(count(&harness), "3/4");
    assert_eq!(current(&harness), "line 20 needle");
}

#[test]
fn leaving_find_cancels_the_search_that_is_out() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    wait(&mut harness, PAUSE);

    key(&mut harness, Key::Esc);
    wait(&mut harness, Duration::ZERO);

    // A later `find` cancels the one before: one of no Session costs the Daemon nothing.
    let calls = asked(&harness);
    assert_eq!(calls.len(), 2);
    assert!(calls[1].1.session_id.is_nil());
}

#[test]
fn a_match_in_collapsed_tool_output_opens_and_shows() {
    let mut harness = quiet_with_read();
    let collapsed = harness.frame();
    open(&mut harness);
    typed(&mut harness, "needle");
    assert_eq!(count(&harness), "no matches");
    wait(&mut harness, PAUSE);

    let all = found(&harness, "needle");
    let id = asked(&harness)[0].0;
    let shown = answer(&mut harness, id, all);

    assert!(shown.contains("hidden needle"), "{shown}");
    assert_eq!(count(&harness), "1/1", "{shown}");
    assert!(current(&harness).ends_with("hidden needle"), "{shown}");
    let left = key(&mut harness, Key::Esc);
    assert_eq!(left, collapsed, "Esc returns to the view as it was");
}

#[test]
fn a_match_in_streaming_text_is_counted_once_before_and_after_it_is_logged() {
    // Whether the Daemon's scan came after the streaming text was logged, or before.
    for logged_before_the_scan in [true, false] {
        let mut harness = searchable();
        let before = found(&harness, "needle");
        harness.model.update_published(|session| {
            session
                .turns_mut_for_test()
                .push(assistant_turn("fresh needle", TurnStatus::Streaming));
        });
        harness.frame();
        open(&mut harness);
        typed(&mut harness, "needle");
        wait(&mut harness, PAUSE);
        let scan = if logged_before_the_scan {
            found(&harness, "needle")
        } else {
            before
        };
        let id = asked(&harness)[0].0;
        answer(&mut harness, id, scan);
        assert_eq!(count(&harness), "4/4", "{}", harness.last_frame());

        harness.model.update_published(|session| {
            let last = session.turns().len() - 1;
            let mut turns = session.turns_mut_for_test();
            let Turn::Assistant(turn) = &mut turns[last] else {
                panic!("not an Assistant Turn");
            };
            let Item::Response(response) = Arc::make_mut(&mut turn.items_mut_for_test()[0]) else {
                panic!("not a response");
            };
            response.push_text_for_test(" and a needle");
        });
        says(&mut harness, "one more needle");
        wait(&mut harness, Duration::ZERO);
        wait(&mut harness, PAUSE);

        // The current match stays, and those that came after it are counted without asking.
        assert_eq!(count(&harness), "4/6", "{}", harness.last_frame());
        assert_eq!(asked(&harness).len(), 1);
    }
}

#[test]
fn find_works_on_loaded_turns_when_the_daemon_cannot_be_reached() {
    let mut harness = searchable();
    wire(&harness).arrive(miso_client::Inbound::Message(ServerMessage::DaemonStopped));
    harness.frame();
    open(&mut harness);
    typed(&mut harness, "needle");

    wait(&mut harness, PAUSE);

    assert!(asked(&harness).is_empty());
    assert_eq!(count(&harness), "3/3 partial", "{}", harness.last_frame());
    ctrl(&mut harness, 'p');
    assert_eq!(count(&harness), "2/3 partial");
    assert_eq!(current(&harness), "line 20 needle");
}

#[test]
fn a_word_that_streams_in_after_an_empty_answer_is_counted_and_shown() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "zebra");
    wait(&mut harness, PAUSE);
    let none = found(&harness, "zebra");
    let id = asked(&harness)[0].0;
    answer(&mut harness, id, none);
    assert_eq!(count(&harness), "no matches");
    key(&mut harness, Key::PageUp);

    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("fresh zebra", TurnStatus::Streaming));
    });
    wait(&mut harness, Duration::ZERO);
    wait(&mut harness, Duration::ZERO);

    assert_eq!(count(&harness), "1/1", "{}", harness.last_frame());
    assert!(harness.last_frame().contains("fresh zebra"));
}

#[test]
fn a_word_that_arrives_hidden_after_an_empty_answer_is_counted_and_opens_nothing() {
    let mut harness = quiet_with_read();
    harness.frame();
    open(&mut harness);
    typed(&mut harness, "zebra");
    wait(&mut harness, PAUSE);
    let none = found(&harness, "zebra");
    let id = asked(&harness)[0].0;
    answer(&mut harness, id, none);

    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(verbosity::tool_turn("hidden zebra"));
    });
    wait(&mut harness, Duration::ZERO);
    let frame = wait(&mut harness, Duration::ZERO);

    assert_eq!(count(&harness), "1/1", "{frame}");
    assert!(!frame.contains("hidden zebra"), "{frame}");
}

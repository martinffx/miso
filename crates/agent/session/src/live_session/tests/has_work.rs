//! `FeedHandle::has_work_to_wake`: whether a live Session has work that loading it would carry
//! on, read off the feed without a command to any loop. The rule itself belongs to the domain and
//! is tested there with the Session it reads; these show that the feed reads the Session the last
//! written line holds.

use super::*;
use miso_core::types::UserMessage;

impl LiveSession {
    /// Commits a User Turn that is pending: a message nothing has sent yet, so work to carry on.
    fn queue_message(&mut self, text: &str) {
        self.change(|draft| {
            draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
                .unwrap();
        });
    }

    /// Commits a full exchange: the message sent, answered, and the answer finalized.
    fn answered(&mut self, text: &str) {
        self.change(|draft| add_finished_user_turn(draft, text));
        self.change(|draft| {
            draft.start_assistant_turn().unwrap();
            draft
                .apply_decider(|s| s.finalize_assistant_turn())
                .unwrap();
        });
    }
}

#[tokio::test]
async fn a_session_with_nothing_to_do_has_no_work_to_wake() {
    let (_dir, live) = new_live();

    assert!(
        !live.feed_handle().has_work_to_wake(),
        "a turnless Session has nothing to carry on"
    );
}

#[tokio::test]
async fn an_unsent_message_is_work_to_wake() {
    let (_dir, mut live) = new_live();

    live.queue_message("hello");

    assert!(
        live.feed_handle().has_work_to_wake(),
        "a message nothing has sent is work loading the Session would send"
    );
}

#[tokio::test]
async fn an_answered_exchange_leaves_no_work_to_wake() {
    let (_dir, mut live) = new_live();

    live.answered("hello");

    assert!(
        !live.feed_handle().has_work_to_wake(),
        "an exchange nothing is waiting on is not work to carry on"
    );
}

#[tokio::test]
async fn a_handle_taken_earlier_reads_the_session_as_it_is_now() {
    let (_dir, mut live) = new_live();
    let feed = live.feed_handle();
    assert!(!feed.has_work_to_wake());

    live.queue_message("hello");

    assert!(
        feed.has_work_to_wake(),
        "a handle taken before the change reads the Session as of the last written line"
    );
    // Every clone reads the same Session: the state is shared, not copied.
    assert!(feed.clone().has_work_to_wake());
}

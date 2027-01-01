use super::*;
use crate::prompt::test_support;
use miso_client::ClientCall;
use miso_core::protocol::Action;
use miso_ui_store::test_support::LiveFixture;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tuirealm::event::{Key, KeyModifiers};

struct Rig {
    fixture: LiveFixture,
    prompt: UpdatePrompt,
    ui: Shared<UiStore>,
    now: Arc<Mutex<Instant>>,
    width: u16,
}

/// A prompt open for miso 0.3.0, as the Runtime mounts it, with a clock the test moves.
fn rig(width: u16) -> Rig {
    let (clock, now) = test_support::test_clock();
    let fixture = LiveFixture::new();
    let mut store = fixture.store();
    store.pin_root();
    let ui = Shared::<UiStore>::default();
    ui.borrow_mut()
        .dispatch(UiAction::OpenUpdate("0.3.0".parse().unwrap()));
    let prompt = UpdatePrompt::new(Shared::new(store), ui.clone(), clock);
    Rig {
        fixture,
        prompt,
        ui,
        now,
        width,
    }
}

impl Rig {
    fn draw(&mut self) -> Vec<String> {
        let height = self.prompt.desired_height(self.width);
        test_support::rows(self.width, height, |frame| {
            self.prompt.view(frame, frame.area())
        })
    }

    fn wait(&self, by: Duration) {
        *self.now.lock().unwrap() += by;
    }

    fn key(&mut self, code: Key) {
        self.prompt
            .on_key(&KeyEvent::new(code, KeyModifiers::empty()));
    }

    /// What was sent: the settings saved and the `update` calls, in order.
    fn sent(&self) -> Vec<String> {
        (self.fixture.wire.sent().into_iter())
            .map(|call| match call.call {
                ClientCall::SelfUpdate(params) => format!("{params:?}"),
                ClientCall::Request(request) => match request.action {
                    Action::SetSetting(setting) => format!("{setting:?}"),
                    other => format!("{other:?}"),
                },
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn open(&self) -> bool {
        self.ui.borrow().select(update_offered).is_some()
    }
}

#[test]
fn each_choice_sends_its_command() {
    let choices: [(char, &[&str]); 3] = [
        ('1', &["Install"]),
        ('2', &["SelfUpdate(Auto)", "Install"]),
        (
            '3',
            &["Skip { version: Version { major: 0, minor: 3, patch: 0 } }"],
        ),
    ];
    for (digit, expected) in choices {
        let mut rig = rig(60);
        rig.draw();
        rig.wait(HELD_KEY_DWELL);

        rig.key(Key::Char(digit));

        assert_eq!(rig.sent(), expected);
        assert!(!rig.open());
    }
}

#[test]
fn esc_closes_it_and_sends_nothing() {
    let mut rig = rig(60);
    rig.draw();

    rig.key(Key::Esc);

    assert!(!rig.open());
    assert!(rig.sent().is_empty());
}

#[test]
fn a_held_enter_does_not_answer_it() {
    let mut rig = rig(60);
    rig.key(Key::Enter);
    rig.draw();

    // Longer than the dwell, at the pace of a key that repeats.
    for _ in 0..30 {
        rig.wait(Duration::from_millis(100));
        rig.key(Key::Enter);
        rig.draw();
    }
    assert!(rig.sent().is_empty() && rig.open());

    rig.wait(HELD_KEY_DWELL);
    rig.key(Key::Enter);
    assert_eq!(rig.sent(), ["Install"]);
}

#[test]
fn it_is_readable_at_narrow_widths() {
    let screen = rig(32).draw();

    for text in [
        "miso 0.3.0 is available.",
        "1. Update",
        "2. Always update",
        "automatically",
        "3. Skip this version",
        "Enter confirm · Esc later",
    ] {
        assert!(test_support::shows(&screen, text), "{text} in {screen:#?}");
    }
}

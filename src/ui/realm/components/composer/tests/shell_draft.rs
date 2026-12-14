use super::*;
use crate::ui::store::agent::awaiting;

/// A sending Composer with a Shell Draft open, `!` typed first.
fn shell_composer() -> (Composer, crate::ui::store::test_support::ActionReceiver) {
    let (mut composer, rx) = sending_composer();
    composer.on(&key(Key::Char('!')));
    assert_eq!(composer.store.borrow().draft_kind(), DraftKind::Shell);
    (composer, rx)
}

fn kind(composer: &Composer) -> DraftKind {
    composer.store.borrow().draft_kind()
}

#[test]
fn slash_at_and_question_mark_are_literal_text_in_a_shell_draft_and_open_no_picker() {
    for ch in ['/', '@', '?'] {
        let (mut composer, _rx) = shell_composer();

        assert_eq!(composer.on(&key(Key::Char(ch))), None);

        assert_eq!(composer.ui.borrow().select(picker_open), None, "{ch}");
        assert_eq!(draft(&composer), ch.to_string(), "{ch}");
        assert_in_step(&composer);
    }
}

#[test]
fn an_at_after_a_space_in_a_shell_draft_is_literal_too() {
    let (mut composer, _rx) = shell_composer();
    for ch in "cat @".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.ui.borrow().select(picker_open), None);
    assert_eq!(draft(&composer), "cat @");
}

#[test]
fn backspace_on_an_empty_shell_draft_closes_it() {
    let (mut composer, _rx) = shell_composer();

    assert_eq!(composer.on(&key(Key::Backspace)), None);

    assert_eq!(kind(&composer), DraftKind::Prompt);
    assert_eq!(draft(&composer), "");
}

#[test]
fn backspace_on_a_shell_draft_with_text_deletes_and_keeps_it_open() {
    let (mut composer, _rx) = shell_composer();
    composer.on(&key(Key::Char('l')));
    composer.on(&key(Key::Char('s')));

    composer.on(&key(Key::Backspace));
    assert_eq!(
        (kind(&composer), draft(&composer)),
        (DraftKind::Shell, "l".into())
    );

    composer.on(&key(Key::Backspace));
    assert_eq!(
        (kind(&composer), draft(&composer)),
        (DraftKind::Shell, String::new())
    );

    composer.on(&key(Key::Backspace));
    assert_eq!(kind(&composer), DraftKind::Prompt);
}

#[test]
fn enter_on_an_empty_shell_draft_sends_nothing_and_keeps_it_open() {
    let (mut composer, mut rx) = shell_composer();

    assert_eq!(composer.on(&key(Key::Enter)), None);
    composer.on(&key(Key::Char(' ')));
    assert_eq!(composer.on(&key(Key::Enter)), None);

    assert!(rx.try_recv().is_err());
    assert!(awaiting(composer.agent.borrow().state()).is_none());
    assert_eq!(kind(&composer), DraftKind::Shell);
}

#[test]
fn enter_sends_the_command_without_the_bang_even_when_it_looks_like_a_built_in() {
    for command in ["ls -la", "/quit", "/help"] {
        let (mut composer, mut rx) = shell_composer();
        for ch in command.chars() {
            composer.on(&key(Key::Char(ch)));
        }

        assert_eq!(composer.on(&key(Key::Enter)), None, "{command}");

        let Ok(Action::SubmitShell {
            submission_id,
            command: sent,
        }) = rx.try_recv()
        else {
            panic!("{command}: one SubmitShell was sent");
        };
        assert_eq!(sent, command);
        assert!(rx.try_recv().is_err(), "{command}");
        assert!(is_awaiting(composer.agent.borrow().state(), submission_id));
        assert_eq!(composer.ui.borrow().select(picker_open), None, "{command}");
        assert!(!composer.ui.borrow().select(crate::ui::store::ui::quit));
    }
}

#[test]
fn a_shell_draft_awaiting_its_acknowledgment_drops_every_key_but_an_interrupt() {
    let (mut composer, _rx) = shell_composer();
    composer.on(&key(Key::Char('l')));
    composer.on(&key(Key::Enter));

    composer.on(&key(Key::Char('x')));
    composer.on(&key(Key::Backspace));

    assert_eq!(
        (kind(&composer), draft(&composer)),
        (DraftKind::Shell, "l".into())
    );
}

#[test]
fn a_pasted_bang_opens_a_shell_draft_and_the_editor_drops_it() {
    let (mut composer, _rx) = sending_composer();

    composer.on(&Event::Paste("!ls -la".into()));

    assert_eq!(kind(&composer), DraftKind::Shell);
    assert_eq!(draft(&composer), "ls -la");
    assert_in_step(&composer);
}

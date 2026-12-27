use super::*;

fn type_two_lines(composer: &mut Composer) {
    for ch in "top".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    for ch in "word".chars() {
        composer.on(&key(Key::Char(ch)));
    }
}

#[test]
fn up_on_a_single_line_draft_recalls_the_older_entry() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    for ch in "hello".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.on(&key(Key::Up)), None);

    assert_eq!(draft(&composer), "earlier");
    assert_eq!(composer_text(&composer), "earlier", "the editor shows it");
}

#[test]
fn ctrl_p_recalls_the_older_entry_like_up() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");

    assert_eq!(composer.on(&ctrl_key(Key::Char('p'))), None);

    assert_eq!(draft(&composer), "earlier");
}

#[test]
fn down_walks_back_to_the_draft_put_aside() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    composer.on(&key(Key::Char('h')));
    composer.on(&key(Key::Up));
    assert_eq!(draft(&composer), "earlier");

    assert_eq!(composer.on(&key(Key::Down)), None);

    assert_eq!(draft(&composer), "h");
    assert_eq!(composer_text(&composer), "h");
}

#[test]
fn up_in_a_multi_line_draft_moves_before_recalling_an_older_entry() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    type_two_lines(&mut composer);

    assert_eq!(composer.on(&key(Key::Up)), None);
    assert_in_step(&composer);
    assert_eq!(draft(&composer), "top\nword", "Up moved the cursor");
    composer.on(&key(Key::Char('X')));
    assert_eq!(draft(&composer), "topX\nword", "Up moved to line one");
    composer.on(&key(Key::Up));
    assert_eq!(draft(&composer), "earlier");
}

#[test]
fn a_word_jump_across_a_blank_line_leaves_the_cursor_unknown_so_up_never_recalls() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    for text in ["abc", "", "def"] {
        for ch in text.chars() {
            composer.on(&key(Key::Char(ch)));
        }
        if text != "def" {
            composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
        }
    }
    composer.on(&alt_key(Key::Char('b')));
    composer.on(&alt_key(Key::Char('b')));

    composer.on(&key(Key::Up));
    assert_eq!(draft(&composer), "abc\n\ndef");
    composer.on(&key(Key::Down));
    assert_eq!(draft(&composer), "abc\n\ndef");
}

#[test]
fn down_in_a_multi_line_draft_moves_before_recalling_a_newer_entry() {
    let mut composer = Composer::detached();
    type_two_lines(&mut composer);
    composer.on(&key(Key::Up));

    assert_eq!(composer.on(&key(Key::Down)), None);
    assert_in_step(&composer);
    composer.on(&key(Key::Char('X')));
    assert_eq!(draft(&composer), "top\nworXd", "Down moved to line two");
}

#[test]
fn down_on_the_last_line_of_a_recalled_entry_recalls_the_newer_one() {
    let mut composer = Composer::detached();
    remember(&composer, "one");
    remember(&composer, "x\ny");
    composer.on(&key(Key::Char('z')));
    composer.on(&key(Key::Up));
    assert_eq!(
        draft(&composer),
        "x\ny",
        "browsing, cursor on the last line"
    );

    composer.on(&key(Key::Up));
    assert_eq!(draft(&composer), "x\ny", "Up moved to line one");
    composer.on(&key(Key::Down));
    assert_eq!(draft(&composer), "x\ny", "Down moved to line two");
    assert_eq!(composer.on(&key(Key::Down)), None);

    assert_eq!(
        draft(&composer),
        "z",
        "the last line recalls the draft put aside"
    );
}

#[test]
fn history_still_works_after_a_delete_word_that_deleted_nothing() {
    for delete_word in [
        ctrl_key(Key::Char('w')),
        key_with_modifiers(Key::Backspace, KeyModifiers::ALT),
    ] {
        let mut composer = Composer::detached();
        remember(&composer, "earlier");
        type_two_lines(&mut composer);
        composer.on(&key(Key::Up));
        composer.on(&ctrl_key(Key::Char('a')));

        composer.on(&delete_word);

        assert_eq!(draft(&composer), "top\nword", "nothing to delete");
        composer.on(&key(Key::Up));
        assert_eq!(draft(&composer), "earlier");
    }
}

#[test]
fn modified_arrows_do_not_recall_history() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");

    for modifiers in [
        KeyModifiers::SHIFT,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL,
    ] {
        for code in [Key::Up, Key::Down] {
            assert_eq!(composer.on(&key_with_modifiers(code, modifiers)), None);
            assert_eq!(draft(&composer), "");
            assert_eq!(composer.ui.borrow().select(picker_open), None);
        }
    }
}

/// A Composer over a root with two running children, `first` launched before `second`.
fn composer_with_children() -> (
    Composer,
    [uuid::Uuid; 2],
    crate::ui::store::test_support::LiveFixture,
) {
    use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
    let mut fixture = LiveFixture::new();
    let mut store = fixture.store();
    let first = child_with_outcome(fixture.live.session(), "first-agent", None);
    let second = child_with_outcome(fixture.live.session(), "second-agent", None);
    publish_child(&mut fixture, &mut store, first.clone());
    publish_child(&mut fixture, &mut store, second.clone());
    let composer = Composer::over(store, ComposerStore::new(Arc::default()));
    (composer, [first.id(), second.id()], fixture)
}

fn viewed(composer: &Composer) -> Option<uuid::Uuid> {
    composer.ui.borrow().select(crate::ui::store::ui::inspected)
}

/// Who has the keys by the Screen the Composer's stores make.
fn keys(composer: &Composer) -> crate::ui::store::screen::Keys {
    let agent = composer.agent.borrow();
    composer
        .ui
        .borrow()
        .select(|ui| crate::ui::store::screen::current(&agent, ui).keys)
}

#[test]
fn only_plain_down_on_an_empty_draft_gives_the_keys_to_the_agent_list() {
    use crate::ui::store::screen::Keys;
    let (mut composer, ..) = composer_with_children();

    assert_eq!(composer.on(&ctrl_key(Key::Char('n'))), None);
    assert_eq!(keys(&composer), Keys::Composer);
    assert_eq!(composer.on(&key(Key::Down)), None);
    assert_eq!(keys(&composer), Keys::AgentList);
    assert_eq!(viewed(&composer), None, "the view stays where it is");
    assert_eq!(composer.ui.borrow().select(picker_open), None);
}

#[test]
fn down_with_a_recalled_entry_still_steps_history() {
    let (mut composer, _, _fixture) = composer_with_children();
    remember(&composer, "earlier");
    composer.on(&key(Key::Up));
    assert_eq!(draft(&composer), "earlier");

    assert_eq!(composer.on(&key(Key::Down)), None);

    assert_eq!(draft(&composer), "");
    assert_eq!(viewed(&composer), None);
    assert_eq!(keys(&composer), crate::ui::store::screen::Keys::Composer);
}

#[test]
fn down_on_an_empty_draft_without_children_gives_the_list_no_keys_and_opens_no_picker() {
    let mut composer = Composer::detached();

    assert_eq!(composer.on(&key(Key::Down)), None);

    assert_eq!(viewed(&composer), None);
    assert_eq!(keys(&composer), crate::ui::store::screen::Keys::Composer);
    assert_eq!(composer.ui.borrow().select(picker_open), None);
}

#[test]
fn a_modified_arrow_bound_to_cursor_up_recalls_the_older_entry() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    rebind(&composer, &[("editor.cursor.up", "up,ctrl+p,ctrl+up")]);

    composer.on(&ctrl_key(Key::Up));

    assert_eq!(draft(&composer), "earlier");
}

#[test]
fn a_rebound_cursor_up_recalls_the_older_entry_and_the_old_ctrl_p_does_not() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    rebind(&composer, &[("editor.cursor.up", "alt+k")]);

    composer.on(&ctrl_key(Key::Char('p')));
    assert_eq!(draft(&composer), "", "ctrl+p no longer moves up");

    composer.on(&key_with_modifiers(Key::Char('k'), KeyModifiers::ALT));
    assert_eq!(draft(&composer), "earlier");
}

#[test]
fn down_on_a_non_empty_draft_outside_history_does_nothing() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));

    assert_eq!(composer.on(&key(Key::Down)), None);
    assert_eq!(draft(&composer), "a");
}

#[test]
fn history_is_not_recalled_by_a_locked_composer() {
    let (mut composer, _rx) = sending_composer();
    remember(&composer, "earlier");
    composer
        .agent
        .borrow_mut()
        .submit("pending".into(), SubmissionSource::Picker)
        .unwrap();

    assert_eq!(composer.on(&key(Key::Up)), None);
    assert_eq!(composer.on(&key(Key::Down)), None);
    assert_eq!(draft(&composer), "");
}

#[test]
fn up_on_a_lower_wrapped_row_moves_the_cursor_before_it_recalls() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    let long = "alpha bravo charlie delta echo foxtrot golf hotel";
    composer.store.borrow_mut().edit(long, long.chars().count());
    // Wrapped at 22 columns, the cursor at the end sits on a lower visual row.
    render_composer_buffer(&mut composer, 22, 8);

    composer.on(&key(Key::Up));
    assert_eq!(
        draft(&composer),
        long,
        "the first Up steps up a wrapped row"
    );
    assert!(cursor(&composer) < long.chars().count());

    for _ in 0..8 {
        composer.on(&key(Key::Up));
        if draft(&composer) != long {
            break;
        }
    }
    assert_eq!(
        draft(&composer),
        "earlier",
        "at the top row Up recalls history"
    );
}

use super::*;

#[test]
fn typing_after_the_slash_filters_the_rows_by_the_draft_token() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    assert!(fixture.drawn().contains("/help"), "every command at first");

    fixture.edits("/m", 2);
    fixture.edits("/mo", 3);

    let rows = fixture.drawn();
    assert!(rows.contains("/model"), "{rows}");
    assert!(!rows.contains("/help"), "{rows}");
    assert_eq!(fixture.draft(), "/mo", "the Picker leaves the draft alone");
}

#[test]
fn the_query_follows_a_deleted_character_back_to_a_wider_list() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    fixture.edits("/mo", 3);
    fixture.edits("/m", 2);
    assert!(fixture.drawn().contains("/mode"), "{}", fixture.drawn());

    fixture.edits("/", 1);

    assert!(fixture.drawn().contains("/help"));
    assert!(fixture.is_open(), "an empty query keeps the picker open");
}

#[test]
fn enter_on_a_skill_writes_it_into_the_draft_with_its_hint_and_closes() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    // `/skill:help` also matches "review" through its description; the hint tells them apart.
    fixture.edits("/review <path>", 14);

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "/review ");
    assert_eq!(fixture.cursor(), 8);
    assert_eq!(fixture.composer.borrow().argument_hint(), "<path>");
    assert!(!fixture.is_open());
    assert!(fixture.sent.try_recv().is_err(), "a Skill is not submitted");
}

#[test]
fn enter_on_an_unmatched_query_keeps_it_as_editable_text() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    for (text, cursor) in [("/z", 2), ("/zz", 3), ("/zzz", 4)] {
        fixture.edits(text, cursor);
    }

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "/zzz");
    assert!(!fixture.is_open());
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn enter_on_an_unmatched_query_puts_the_cursor_after_the_space_before_what_follows() {
    let mut fixture = fixture();
    fixture.edits("/zzz abc", 4);
    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
    fixture.event();

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "/zzz abc");
    assert_eq!(fixture.cursor(), 5);
}

#[test]
fn escape_gives_back_a_leading_space_the_draft_had() {
    let mut fixture = fixture();
    fixture.opens_after("/ abc");
    assert_eq!(fixture.draft(), "/ abc", "no space is added to the preview");

    fixture.forwards(PickerKey::Close);

    assert_eq!(fixture.draft(), " abc");
}

#[test]
fn enter_on_a_built_in_submits_it_alone_and_leaves_the_users_draft() {
    let mut fixture = fixture();
    fixture.opens_after("/abc");
    assert_eq!(
        fixture.draft(),
        "/ abc",
        "the command and the draft stay apart"
    );
    fixture.edits("/h abc", 2);
    fixture.edits("/he abc", 3);

    fixture.forwards(PickerKey::Select);

    let Ok(Command::SubmitComposer { text, .. }) = fixture.sent.try_recv() else {
        panic!("the built-in is submitted")
    };
    assert_eq!(text, "/help");
    assert!(
        fixture.sent.try_recv().is_err(),
        "only the built-in is sent"
    );
    assert_eq!(fixture.draft(), "abc");
    assert_eq!(fixture.cursor(), 0);
    assert!(!fixture.is_open());
    assert!(awaiting(fixture.agent.borrow().state()).is_some());
}

#[test]
fn escape_puts_the_draft_back_with_the_cursor_at_the_start_and_sends_nothing() {
    let mut fixture = fixture();
    fixture.opens_after("/foo");
    fixture.edits("/x foo", 2);
    assert_eq!(fixture.draft(), "/x foo");

    fixture.forwards(PickerKey::Close);

    assert_eq!(fixture.draft(), "foo");
    assert_eq!(fixture.cursor(), 0);
    assert!(!fixture.is_open());
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn deleting_the_slash_closes_the_picker_and_brings_the_draft_back() {
    let mut fixture = fixture();
    fixture.opens_after("/abc");
    assert_eq!(fixture.draft(), "/ abc");

    fixture.edits(" abc", 0);

    assert_eq!(fixture.draft(), "abc");
    assert!(!fixture.is_open());
}

#[test]
fn down_previews_the_next_row_in_the_draft_and_up_goes_back() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    assert_eq!(fixture.draft(), "/");

    fixture.forwards(PickerKey::Next);
    assert_eq!(fixture.draft(), "/clear ");
    assert_eq!(fixture.cursor(), 7);
    assert_eq!(fixture.composer.borrow().argument_hint(), "");

    fixture.forwards(PickerKey::Previous);
    assert_eq!(fixture.draft(), "/help ");
    assert!(fixture.is_open());
}

#[test]
fn a_character_typed_over_a_preview_extends_the_query_the_user_typed() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    fixture.forwards(PickerKey::Next);
    assert_eq!(fixture.draft(), "/clear ");

    fixture.edits("/clear x", 8);

    assert_eq!(fixture.draft(), "/x", "the preview gives way to the query");
    assert_eq!(fixture.cursor(), 2);
}

#[test]
fn a_restoration_over_a_preview_leaves_the_picker_and_puts_the_draft_back() {
    let mut fixture = fixture();
    fixture.opens_after("/abc");
    fixture.forwards(PickerKey::Next);

    fixture.edits("/review x", 9);

    assert!(!fixture.is_open());
    assert_eq!(fixture.draft(), "abc");
}

#[test]
fn a_multi_line_restoration_while_the_picker_is_open_does_not_duplicate_the_rest() {
    let mut fixture = fixture();
    fixture.edits("/h abc", 2);
    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
    fixture.event();

    fixture.edits("/review x\n\ny", 12);

    assert!(!fixture.is_open());
    assert_eq!(fixture.draft(), " abc");
    fixture.event();
    assert_eq!(fixture.draft(), " abc", "nothing grows on the next event");
}

#[test]
fn asking_for_the_command_picker_on_a_multi_line_draft_opens_nothing() {
    let mut fixture = fixture();
    fixture.edits("/h\nabc", 2);

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
    fixture.event();

    assert!(!fixture.is_open());
    assert_eq!(fixture.draft(), "/h\nabc");
}

#[test]
fn deleting_over_a_preview_with_no_query_closes_the_picker() {
    let mut fixture = fixture();
    fixture.opens_after("/foo");
    fixture.forwards(PickerKey::Next);
    assert_eq!(fixture.draft(), "/clear foo");

    fixture.edits("/clearfoo", 6);

    assert_eq!(fixture.draft(), "foo");
    assert!(!fixture.is_open());
}

#[test]
fn a_close_requested_elsewhere_restores_the_draft() {
    let mut fixture = fixture();
    fixture.opens_after("/abc");

    fixture.ui.borrow_mut().dispatch(UiAction::ClosePicker);
    fixture.event();

    assert_eq!(fixture.draft(), "abc");
    assert!(fixture.drawn().trim().is_empty(), "nothing is drawn");
}

#[test]
fn another_open_request_starts_over_from_the_draft_token() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    fixture.edits("/mo", 3);

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
    fixture.event();

    assert!(
        fixture.drawn().contains("/mo"),
        "the draft token still filters"
    );
    assert!(!fixture.drawn().contains("/help"));
}

#[test]
fn a_request_with_no_slash_in_the_draft_writes_one() {
    let mut fixture = fixture();

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
    fixture.event();

    assert_eq!(fixture.draft(), "/");
    assert!(fixture.drawn().contains("/help"));
}

#[test]
fn it_wants_a_row_per_match_and_at_least_one() {
    let mut fixture = fixture();
    assert_eq!(fixture.picker.desired_height(80), 0, "closed");
    fixture.opens_after("/");
    let all = fixture.picker.desired_height(80);
    assert!(all > 3, "{all}");

    fixture.edits("/mo", 3);
    assert_eq!(fixture.picker.desired_height(80), 2, "/mode and /model");

    for (text, cursor) in [("/mox", 4), ("/moxx", 5)] {
        fixture.edits(text, cursor);
    }
    assert_eq!(
        fixture.picker.desired_height(80),
        1,
        "no match still keeps a row"
    );
}

#[test]
fn it_ignores_keys_forwarded_before_a_picker_is_asked_for() {
    let mut fixture = fixture();
    fixture.forwards(PickerKey::Select);
    fixture.edits("/zzz", 4);
    assert_eq!(fixture.draft(), "/zzz");
    assert!(fixture.sent.try_recv().is_err());
}

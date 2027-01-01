use super::*;
use crate::submit::send_submission;
use miso_core::config::ToolLimits;
use miso_ui_store::agent::SubmissionSource;
use miso_ui_store::ui::{permissions_open, quit, trust_open};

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
    for (text, cursor) in [("/r", 2), ("/re", 3), ("/rev", 4), ("/review", 7)] {
        fixture.edits(text, cursor);
    }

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
fn enter_on_a_pure_ui_built_in_opens_it_alone_and_leaves_the_users_draft() {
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

    assert!(
        fixture.sent.try_recv().is_err(),
        "a pure-UI built-in sends nothing"
    );
    assert_eq!(fixture.draft(), "abc");
    assert_eq!(fixture.cursor(), 0);
    assert!(awaiting(fixture.agent.borrow().state()).is_none());
    assert_eq!(
        fixture.ui.borrow().select(picker_open),
        Some(PickerKind::Help),
        "the Help picker was asked for"
    );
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

    fixture.edits("/mod", 4);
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

/// Everything running `/name` does that a test can see: the picker or panel it opens, a quit,
/// a shutdown request and the Actions sent.
fn effects(fixture: &mut Fixture) -> String {
    let (picker, permissions, trust, quit) = {
        let ui = fixture.ui.borrow();
        (
            ui.select(picker_open),
            ui.select(permissions_open),
            ui.select(trust_open),
            ui.select(quit),
        )
    };
    let mut sent = Vec::new();
    while let Ok(action) = fixture.sent.try_recv() {
        sent.push(match action {
            Action::SubmitComposer { text, .. } => format!("submit {text}"),
            other => format!("{other:?}"),
        });
    }
    let shutdown = fixture.sent.shutdown_asked();
    format!("{picker:?} {permissions} {trust} {quit} {shutdown} {sent:?}")
}

/// What running `text` outright does, as the Client resolves it.
fn effects_of_running(text: &str) -> String {
    let mut fixture = fixture();
    send_submission(
        &fixture.agent,
        &fixture.ui,
        &Shared::default(),
        &fixture.composer,
        text.to_string(),
        SubmissionSource::Picker,
    );
    effects(&mut fixture)
}

/// The user types `/` and then `typed` and presses Enter; what that did.
fn effects_of_typing(typed: &str) -> String {
    let mut fixture = fixture();
    fixture.opens_after("/");
    let mut text = String::from("/");
    for ch in typed.chars() {
        text.push(ch);
        fixture.edits(&text, text.chars().count());
    }
    fixture.forwards(PickerKey::Select);
    effects(&mut fixture)
}

#[test]
fn typing_a_built_ins_full_name_and_enter_runs_that_built_in() {
    let idle = effects_of_running("/nothing-here");
    for command in miso_core::command::registry::commands() {
        let ran = effects_of_typing(command.name);
        assert_eq!(
            ran,
            effects_of_running(&format!("/{}", command.name)),
            "/{}",
            command.name
        );
        assert_ne!(ran, idle, "/{} did something", command.name);
    }
}

#[test]
fn a_prefix_runs_the_first_built_in_that_starts_with_it() {
    assert_eq!(effects_of_typing("ex"), effects_of_running("/exit"));
    // `/reload` takes `re`, so `/restart` needs `res`; it still comes before `/review`, the Skill.
    assert_eq!(effects_of_typing("res"), effects_of_running("/restart"));
}

#[test]
fn a_name_ranks_before_a_row_that_only_mentions_it() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    for (text, cursor) in [("/m", 2), ("/mo", 3), ("/mod", 4), ("/mode", 5)] {
        fixture.edits(text, cursor);
    }
    let rows = fixture.drawn();
    let (mode, model) = (rows.find("/mode"), rows.find("/model"));
    assert!(mode < model && model.is_some(), "{rows}");
}

/// Gives the Picker these Skills, each `(name, description)`.
fn with_skills(fixture: &mut Fixture, skills: &[(&str, &str)]) {
    let root = fixture._root.path().join("described");
    for (name, description) in skills {
        let package = root.join(".agents/skills").join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\nBody"),
        )
        .unwrap();
    }
    let skills = SkillCatalog::discover(None, &root, None, &ToolLimits::default());
    fixture
        .picker
        .reload(Arc::new(skills), Default::default(), Arc::default());
}

/// The command each drawn row offers, top first.
fn offered(fixture: &mut Fixture) -> Vec<String> {
    fixture
        .drawn()
        .lines()
        .filter_map(|row| row.split_whitespace().find(|word| word.starts_with('/')))
        .map(str::to_string)
        .collect()
}

#[test]
fn a_name_is_listed_without_the_rows_that_only_describe_it() {
    let mut fixture = fixture();
    with_skills(
        &mut fixture,
        &[
            ("oracle-grill-me", "Grill the user about a plan"),
            ("spec-brainstorm", "Design before a plan is written"),
            ("spec-implement", "Execute an approved plan"),
            ("spec-plan", "Write approved implementation plans"),
        ],
    );
    fixture.opens_after("/");

    types(&mut fixture, "plan");

    assert_eq!(offered(&mut fixture), ["/plan", "/spec-plan"]);
}

#[test]
fn descriptions_are_searched_when_no_name_matches() {
    let mut fixture = fixture();
    with_skills(
        &mut fixture,
        &[
            ("zeta", "Tidy the Changelog"),
            ("alpha", "Write a changelog entry"),
        ],
    );
    fixture.opens_after("/");

    types(&mut fixture, "CHANGELOG");

    assert_eq!(
        offered(&mut fixture),
        ["/alpha", "/zeta"],
        "in catalogue order"
    );
}

#[test]
fn names_that_match_alike_are_listed_shortest_first_then_in_catalogue_order() {
    let mut fixture = fixture();
    fixture.opens_after("/");

    types(&mut fixture, "re");

    assert_eq!(
        offered(&mut fixture)[..3],
        ["/reload", "/review", "/restart"]
    );
}

#[test]
fn the_highlight_stays_while_the_query_does_and_returns_to_the_top_when_it_changes() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    fixture.forwards(PickerKey::Next);

    fixture.edits("/clear ", 7);
    assert!(fixture.drawn().contains("> /clear"), "{}", fixture.drawn());

    types(&mut fixture, "re");
    assert!(fixture.drawn().contains("> /reload"), "{}", fixture.drawn());
}

/// The user types `text` at the cursor, one character at a time.
fn types(fixture: &mut Fixture, text: &str) {
    for ch in text.chars() {
        let cursor = fixture.cursor();
        let mut draft: Vec<char> = fixture.draft().chars().collect();
        draft.insert(cursor, ch);
        fixture.edits(&draft.iter().collect::<String>(), cursor + 1);
    }
}

#[test]
fn a_space_after_plan_closes_the_picker_and_keeps_the_text() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    types(&mut fixture, "plan");
    assert!(fixture.is_open(), "the name alone still browses");

    types(&mut fixture, " ");

    assert!(!fixture.is_open());
    assert_eq!(fixture.draft(), "/plan ");
    assert_eq!(fixture.cursor(), 6);
    assert!(fixture.sent.try_recv().is_err(), "nothing is sent");

    fixture.edits("/plan", 5);
    assert!(!fixture.is_open(), "deleting the space does not reopen it");
}

#[test]
fn a_space_after_plan_keeps_the_draft_that_followed_the_command() {
    let mut fixture = fixture();
    fixture.opens_after("/foo");

    types(&mut fixture, "plan ");

    assert!(!fixture.is_open());
    assert_eq!(fixture.draft(), "/plan foo");
    assert_eq!(fixture.cursor(), 6);
}

#[test]
fn a_space_after_plan_over_another_previewed_row_writes_plan_and_closes() {
    let mut fixture = fixture();
    let skills =
        miso_ui_store::test_support::skill_catalog(fixture._root.path(), &[("planner", "")]);
    fixture
        .picker
        .reload(Arc::new(skills), Default::default(), Arc::default());
    fixture.opens_after("/");
    types(&mut fixture, "plan");
    fixture.forwards(PickerKey::Next);
    assert_eq!(fixture.draft(), "/planner ");

    types(&mut fixture, " ");

    assert!(!fixture.is_open());
    assert_eq!(fixture.draft(), "/plan ");
    assert_eq!(fixture.cursor(), 6);
}

#[test]
fn a_space_after_a_name_that_takes_no_arguments_keeps_the_picker_open() {
    for typed in ["planner x", "zzz x", "start a", "clear x", "model "] {
        let mut fixture = fixture();
        fixture.opens_after("/");

        types(&mut fixture, typed);

        assert!(fixture.is_open(), "{typed}");
        assert_eq!(fixture.draft(), format!("/{typed}"));
    }
}

/// The arguments would match the Skill's own hint or description, and Enter in the picker would
/// write the row over them.
#[test]
fn a_space_after_plan_or_a_skill_closes_the_picker_and_keeps_the_arguments() {
    for typed in [
        "review <path>",
        "review code",
        "skill:review code",
        "skill:help me",
    ] {
        let mut fixture = fixture();
        fixture.opens_after("/");

        types(&mut fixture, typed);

        assert!(!fixture.is_open(), "{typed}");
        assert_eq!(fixture.draft(), format!("/{typed}"));
        assert!(fixture.sent.try_recv().is_err(), "nothing is sent");
    }
}

#[test]
fn enter_after_a_built_in_and_a_space_runs_it_and_restores_the_draft() {
    let mut fixture = fixture();
    fixture.opens_after("/foo");
    types(&mut fixture, "clear ");

    fixture.forwards(PickerKey::Select);

    assert!(fixture.sent.try_recv().is_ok(), "the built-in is run");
    assert_eq!(fixture.draft(), "foo");
}

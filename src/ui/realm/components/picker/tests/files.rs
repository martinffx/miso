use super::*;
use crate::ui::realm::submit::send_submission;
use crate::ui::store::agent::SubmissionSource;

#[test]
fn results_from_the_search_fill_the_list_on_tick() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    let rows = fixture.drawn();
    assert!(rows.contains("scanning files"), "{rows}");

    fixture.finds_latest(&["README.md", "src/main.rs"]);

    let rows = fixture.drawn();
    assert!(!rows.contains("scanning files"), "{rows}");
    let readme = rows.find("README.md").expect(&rows);
    let main = rows.find("src/main.rs").expect(&rows);
    assert!(readme < main, "ranked results in order:\n{rows}");
    assert_eq!(fixture.picker.desired_height(80), 2);
}

#[test]
fn the_query_is_what_follows_the_at_in_the_draft() {
    let mut fixture = fixture();
    fixture.opens_files_after("open ");
    fixture.finds_latest(&["src/main.rs", "tests/main.rs"]);

    fixture.edits("open @t", 7);
    let rows = fixture.drawn();
    assert!(
        rows.find("tests/main.rs").unwrap() < rows.find("src/main.rs").unwrap_or(usize::MAX),
        "{rows}"
    );

    fixture.edits("open @", 6);
    let rows = fixture.drawn();
    assert!(
        rows.find("src/main.rs").unwrap() < rows.find("tests/main.rs").unwrap(),
        "an empty query ranks as before:\n{rows}"
    );
    assert!(fixture.is_open());
    assert_eq!(
        fixture.draft(),
        "open @",
        "the Picker leaves the draft alone"
    );
}

#[test]
fn a_result_that_arrives_after_typing_ranks_with_the_typed_query() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    fixture.edits("@t", 2);

    fixture.finds_latest(&["src/main.rs", "tests/main.rs"]);

    let rows = fixture.drawn();
    assert!(
        rows.find("tests/main.rs").unwrap() < rows.find("src/main.rs").unwrap_or(usize::MAX),
        "{rows}"
    );
}

#[test]
fn a_superseded_search_is_ignored_and_the_picker_stays_open() {
    use crate::protocol::{ClientCall, ServerMessage, ServerResult};
    let live = crate::ui::store::test_support::LiveFixture::new();
    let mut fixture = fixture_over(live.store(), live.receiver());
    fixture.opens_files_after("");
    fixture.forwards(PickerKey::Close);
    fixture.opens_files_after("");
    let asked: Vec<_> = live
        .wire
        .sent()
        .into_iter()
        .filter(|message| matches!(message.call, ClientCall::Files(_)))
        .collect();
    assert_eq!(asked.len(), 2, "each opening asked the Daemon");
    let answer = |fixture: &mut Fixture, call: &crate::protocol::ClientMessage, path: &str| {
        live.wire
            .arrive(crate::client::Inbound::Message(ServerMessage::Result {
                id: call.id,
                result: ServerResult::Files(vec![FileReference::from_path(path)]),
            }));
        fixture.agent.borrow_mut().drain_inbound();
        fixture.event();
    };

    answer(&mut fixture, &asked[0], "old.rs");

    let rows = fixture.drawn();
    assert!(!rows.contains("old.rs"), "{rows}");
    assert!(rows.contains("scanning files"), "{rows}");
    answer(&mut fixture, &asked[1], "new.rs");
    assert!(fixture.drawn().contains("new.rs"));
}

#[test]
fn closing_cancels_the_search_and_a_late_result_is_dropped() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    let generation = fixture.picker.search_generation();

    fixture.forwards(PickerKey::Close);
    fixture.finds(generation, &["late.rs"]);

    assert!(!fixture.is_open());
    assert!(!fixture.drawn().contains("late.rs"));
    assert_eq!(fixture.draft(), "@", "what was typed stays");
}

#[test]
fn backspace_over_the_at_closes_the_picker() {
    let mut fixture = fixture();
    fixture.opens_files_after("");

    fixture.edits("", 0);

    assert!(!fixture.is_open());
    assert!(fixture.picker.search_cancelled());
}

#[test]
fn a_newline_neither_closes_the_picker_nor_changes_the_query() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    fixture.edits("@foo", 4);
    fixture.finds_latest(&["src/foo.rs", "src/bar.rs"]);

    fixture.edits("@foo\n", 5);
    assert!(fixture.is_open());
    let rows = fixture.drawn();
    assert!(
        rows.contains("src/foo.rs") && !rows.contains("src/bar.rs"),
        "{rows}"
    );

    fixture.edits("@foo", 4);
    assert!(fixture.is_open());
    assert!(!fixture.drawn().contains("src/bar.rs"));
}

#[test]
fn enter_replaces_the_token_up_to_the_cursor_with_the_reference_and_closes() {
    let mut fixture = fixture();
    fixture.opens_files_after("open ");
    fixture.edits("open @tests main", 16);
    fixture.finds_latest(&["tests/main.rs"]);

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "open @tests/main.rs ");
    assert_eq!(fixture.cursor(), 20);
    assert!(!fixture.is_open());
    assert!(fixture.picker.search_cancelled());
    assert!(
        fixture.sent.try_recv().is_err(),
        "a reference is not submitted"
    );
}

#[test]
fn enter_keeps_what_follows_the_cursor() {
    let mut fixture = fixture();
    fixture.opens_files_after("see ");
    fixture.edits("see @sr now", 7);
    fixture.finds_latest(&["src/main.rs"]);

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "see @src/main.rs  now");
    assert_eq!(fixture.cursor(), 17);
}

#[test]
fn a_request_with_no_at_before_the_cursor_opens_nothing() {
    let mut fixture = fixture();
    fixture.edits("hello", 5);

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Files));
    fixture.event();

    assert!(fixture.drawn().trim().is_empty());
    assert_eq!(fixture.picker.desired_height(80), 0);
    assert!(!fixture.is_open(), "the request is withdrawn");
}

#[test]
fn a_request_at_the_start_of_the_draft_is_withdrawn_too() {
    let mut fixture = fixture();
    fixture.edits("@", 0);

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Files));
    fixture.event();

    assert!(!fixture.is_open());
}

#[test]
fn a_path_with_a_terminator_is_quoted() {
    for (path, expected) in [
        ("path with space.rs", "@\"path with space.rs\" "),
        ("report,final.rs", "@\"report,final.rs\" "),
        ("plain.rs", "@plain.rs "),
    ] {
        let mut fixture = fixture();
        fixture.opens_files_after("");
        fixture.finds_latest(&[path]);
        fixture.forwards(PickerKey::Select);
        assert_eq!(fixture.draft(), expected);
    }
}

#[test]
fn enter_on_the_loading_row_or_no_match_closes_without_inserting() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    fixture.forwards(PickerKey::Select);
    assert_eq!(fixture.draft(), "@");
    assert!(!fixture.is_open());

    fixture.opens_files_after("");
    fixture.finds_latest(&["src/main.rs"]);
    fixture.edits("@zzzz", 5);
    fixture.forwards(PickerKey::Select);
    assert_eq!(fixture.draft(), "@zzzz");
    assert!(!fixture.is_open());
    assert!(fixture.picker.search_cancelled());
}

#[test]
fn a_reference_that_would_overflow_the_input_limit_leaves_the_draft_as_it_was() {
    let mut fixture = fixture();
    let prefix = format!("{} ", "x".repeat(31_997));
    fixture.opens_files_after(&prefix);
    fixture.edits(&format!("{prefix}@a"), 32_000);
    fixture.finds_latest(&["longer.rs"]);

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), format!("{prefix}@a"));
    assert_eq!(fixture.cursor(), 32_000);
    assert!(!fixture.is_open());
}

#[test]
fn enter_while_a_submission_awaits_leaves_the_picker_open() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    fixture.finds_latest(&["src/main.rs"]);
    send_submission(
        &fixture.agent,
        &fixture.ui,
        &Shared::default(),
        &fixture.composer,
        "hello".to_string(),
        SubmissionSource::Picker,
    );
    assert!(awaiting(fixture.agent.borrow().state()).is_some());

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "@");
    assert!(fixture.is_open());
}

#[test]
fn down_and_up_move_the_highlight_without_touching_the_draft() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    fixture.finds_latest(&["a.rs", "b.rs"]);

    fixture.forwards(PickerKey::Next);
    assert_eq!(fixture.draft(), "@", "no preview in the draft");
    fixture.forwards(PickerKey::Next);
    fixture.forwards(PickerKey::Previous);
    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "@b.rs ");
}

#[test]
fn agents_come_first_and_a_file_named_like_one_is_disambiguated() {
    let mut fixture = fixture();
    fixture
        .picker
        .set_agent_catalog(Arc::new(AgentCatalog::default()));
    fixture.opens_files_after("");
    fixture.edits("@gen", 4);
    fixture.finds_latest(&["general", "general.rs"]);
    assert!(fixture.drawn().contains("agent"), "{}", fixture.drawn());

    fixture.forwards(PickerKey::Next);
    fixture.forwards(PickerKey::Select);
    assert_eq!(fixture.draft(), "@./general ", "the file is the second row");
}

#[test]
fn a_dot_slash_query_names_files_only() {
    let mut fixture = fixture();
    fixture
        .picker
        .set_agent_catalog(Arc::new(AgentCatalog::default()));
    fixture.opens_files_after("");
    fixture.edits("@./general", 10);
    fixture.finds_latest(&["general"]);

    assert!(!fixture.drawn().contains("agent"), "{}", fixture.drawn());
    fixture.forwards(PickerKey::Select);
    assert_eq!(fixture.draft(), "@./general ");
}

#[test]
fn enter_on_an_agent_row_writes_the_mention_and_launches_nothing() {
    let mut fixture = fixture();
    fixture
        .picker
        .set_agent_catalog(Arc::new(AgentCatalog::default()));
    fixture.opens_files_after("");
    fixture.edits("@gen", 4);
    fixture.finds_latest(&["general"]);

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "@general ");
    assert!(
        fixture.sent.try_recv().is_err(),
        "a mention launches nothing"
    );
}

/// Behind the Daemon the Picker asks the Daemon for the files and ranks what it sends.
#[test]
fn behind_the_daemon_the_picker_shows_the_ranked_files_the_daemon_sent() {
    use crate::protocol::{ClientCall, OpenParams, OpenStart, ServerMessage, ServerResult};
    use crate::ui::store::agent::remote::fake::FakeConnection;
    let wire = FakeConnection::default();
    let open = OpenParams {
        start: OpenStart::New,
        cwd: std::path::PathBuf::from("/work"),
        env: std::collections::BTreeMap::new(),
    };
    let snapshot = crate::protocol::Snapshot {
        seq: 0,
        session: crate::agent::types::Session::default(),
        live: Vec::new(),
        children: Vec::new(),
    };
    let sent = crate::ui::store::test_support::ActionReceiver::over(wire.clone());
    let mut fixture = fixture_over(
        AgentStore::remote(Box::new(wire.clone()), open, snapshot),
        sent,
    );

    fixture.opens_files_after("");

    let call = wire.sent().pop().expect("the Picker asked the Daemon");
    assert!(matches!(call.call, ClientCall::Files(_)));
    assert!(fixture.drawn().contains("scanning files"));
    wire.arrive(crate::client::Inbound::Message(ServerMessage::Result {
        id: call.id,
        result: ServerResult::Files(
            ["src/lib.rs", "README.md", "src/main.rs"]
                .map(FileReference::from_path)
                .to_vec(),
        ),
    }));
    fixture.agent.borrow_mut().drain_inbound();
    fixture.event();
    fixture.edits("@main", 5);

    let rows = fixture.drawn();
    assert!(!rows.contains("scanning files"), "{rows}");
    assert!(rows.contains("src/main.rs"), "{rows}");
    assert!(!rows.contains("README.md"), "ranked by the query:\n{rows}");
}

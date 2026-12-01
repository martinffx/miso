use super::*;
use crate::agent::definitions::AgentCatalog;
use crate::agent::protocol::Command;
use crate::ui::realm::StartupSelectionMetadata;
use crate::ui::realm::file_reference::FileReference;
use crate::ui::store::agent::awaiting;
use crate::ui::store::ui::{PickerKey, PickerRequest, UiAction, picker_open};
use tokio::sync::mpsc::UnboundedReceiver;
use tuirealm::event::Event;

/// A Picker over real stores and an Agent that hands the Commands it is sent to `sent`. Its
/// Skills are `review` (hint `<path>`) and `help`.
struct Fixture {
    picker: Picker,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    agent: Shared<AgentStore>,
    sent: UnboundedReceiver<Command>,
    _root: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    fixture_over(AgentStore::detached().with_sink(tx), sent)
}

/// A Picker over `agent`, whose Commands arrive on `sent`.
fn fixture_over(agent: AgentStore, sent: UnboundedReceiver<Command>) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    for (name, hint) in [("review", "argument-hint: <path>\n"), ("help", "")] {
        let package = root.path().join(".agents/skills").join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Review code\n{hint}---\nBody"),
        )
        .unwrap();
    }
    let skills = Arc::new(crate::skills::SkillCatalog::discover(
        None,
        root.path(),
        None,
        &crate::config::ToolLimits::default(),
    ));
    let agent = Shared::new(agent);
    let ui = Shared::new(UiStore::default());
    let composer = Shared::new(ComposerStore::new(skills.clone()));
    let picker = Picker::new(
        agent.clone(),
        ui.clone(),
        composer.clone(),
        Shared::default(),
        skills,
        StartupSelectionMetadata::default(),
    );
    Fixture {
        picker,
        ui,
        composer,
        agent,
        sent,
        _root: root,
    }
}

impl Fixture {
    /// What the Composer does for `@`: types it after `before` and asks for the picker.
    fn opens_files_after(&mut self, before: &str) {
        let text = format!("{before}@");
        let cursor = text.chars().count();
        self.edits(&text, cursor);
        self.ui
            .borrow_mut()
            .dispatch(UiAction::OpenPicker(PickerRequest::Files));
        self.event();
    }

    /// The search worker, numbered `generation`, finds `paths`; the next event takes them in.
    fn finds(&mut self, generation: u64, paths: &[&str]) {
        self.picker.deliver_search(
            generation,
            paths
                .iter()
                .copied()
                .map(FileReference::from_path)
                .collect(),
        );
        self.event();
    }

    /// The latest search finds `paths`.
    fn finds_latest(&mut self, paths: &[&str]) {
        let generation = self.picker.search_generation();
        self.finds(generation, paths);
    }

    /// The next event the application would hand the Picker.
    fn event(&mut self) {
        self.picker.on(&Event::Tick);
    }

    /// The user edited the draft in the Composer, which told the Composer Store.
    fn edits(&mut self, text: &str, cursor: usize) {
        self.composer.borrow_mut().edit(text, cursor);
        self.event();
    }

    /// What the Composer does for `/` at the start of the draft: types it and asks for the picker.
    fn opens_after(&mut self, draft_after_slash: &str) {
        self.edits(draft_after_slash, 1);
        self.ui
            .borrow_mut()
            .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        self.event();
    }

    /// The Composer forwards `key`.
    fn forwards(&mut self, key: PickerKey) {
        self.ui.borrow_mut().dispatch(UiAction::PickerKey(key));
        self.event();
    }

    fn draft(&self) -> String {
        self.composer.borrow().draft().to_string()
    }

    fn cursor(&self) -> usize {
        self.composer.borrow().cursor()
    }

    fn is_open(&self) -> bool {
        self.ui.borrow().select(picker_open).is_some()
    }

    fn drawn(&mut self) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 14)).unwrap();
        terminal
            .draw(|frame| self.picker.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..14)
            .map(|y| {
                (0..60)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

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
    let mut fixture = fixture();
    fixture.opens_files_after("");
    let stale = fixture.picker.search_generation() - 1;

    fixture.finds(stale, &["old.rs"]);

    let rows = fixture.drawn();
    assert!(!rows.contains("old.rs"), "{rows}");
    assert!(rows.contains("scanning files"), "{rows}");
    fixture.finds_latest(&["new.rs"]);
    assert!(fixture.drawn().contains("new.rs"));
}

#[test]
fn closing_cancels_the_search_and_a_late_result_is_dropped() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    let generation = fixture.picker.search_generation();

    fixture.forwards(PickerKey::Close);
    assert!(fixture.picker.search_cancelled());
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

mod modal;

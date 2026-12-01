use super::*;
use crate::agent::protocol::Command;
use crate::ui::store::agent::awaiting;
use crate::ui::store::ui::{PickerKey, UiAction, picker_open};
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
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let agent = Shared::new(AgentStore::detached().with_sink(tx));
    let ui = Shared::new(UiStore::default());
    let composer = Shared::new(ComposerStore::new(skills.clone()));
    let picker = Picker::new(
        agent.clone(),
        ui.clone(),
        composer.clone(),
        Shared::default(),
        skills,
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
            .dispatch(UiAction::OpenPicker(PickerKind::Commands));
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
        .dispatch(UiAction::OpenPicker(PickerKind::Commands));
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
        .dispatch(UiAction::OpenPicker(PickerKind::Commands));
    fixture.event();

    assert_eq!(fixture.draft(), "/");
    assert!(fixture.drawn().contains("/help"));
}

#[test]
fn it_wants_a_row_per_match_and_at_least_one() {
    let mut fixture = fixture();
    assert_eq!(fixture.picker.desired_height(), 0, "closed");
    fixture.opens_after("/");
    let all = fixture.picker.desired_height();
    assert!(all > 3, "{all}");

    fixture.edits("/mo", 3);
    assert_eq!(fixture.picker.desired_height(), 2, "/mode and /model");

    for (text, cursor) in [("/mox", 4), ("/moxx", 5)] {
        fixture.edits(text, cursor);
    }
    assert_eq!(
        fixture.picker.desired_height(),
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

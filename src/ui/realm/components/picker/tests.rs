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
    /// The same Picker, its Modal catalogs starting from `startup`.
    fn with_startup(mut self, startup: StartupSelectionMetadata) -> Self {
        self.picker = Picker::new(
            self.agent.clone(),
            self.ui.clone(),
            self.composer.clone(),
            Shared::default(),
            Arc::default(),
            startup,
        );
        self
    }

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

mod commands;
mod files;
mod modal;

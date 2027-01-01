use super::*;
use crate::{PickStores, StartupSelectionMetadata};
use miso_core::config::{ModelNames, ProviderTable};
use miso_core::definitions::AgentCatalog;
use miso_core::frecency::Picks;
use miso_core::protocol::Action;
use miso_ui_store::agent::awaiting;
use miso_ui_store::ui::{PickerKey, PickerRequest, UiAction, picker_open};
use std::collections::BTreeMap;
use std::path::Path;
use tuirealm::event::Event;

/// The provider table and model names the Picker tests list models from.
fn test_model_sources() -> (ProviderTable, ModelNames) {
    let names = ModelNames::new(BTreeMap::from([
        (
            "openai".to_string(),
            vec![
                "gpt-6-luna".to_string(),
                "gpt-6.1-sol".to_string(),
                "gpt-6.2-sol".to_string(),
            ],
        ),
        ("anthropic".to_string(), vec!["claude-opus-5-5".to_string()]),
        (
            "openrouter".to_string(),
            vec![
                "anthropic/claude-opus-5.5".to_string(),
                "moonshotai/kimi-k3".to_string(),
                "moonshotai/kimi-k3.1-pro".to_string(),
            ],
        ),
    ]));
    (ProviderTable::built_in(), names)
}

/// A Picker over real stores and an Agent that hands the Commands it is sent to `sent`. Its
/// Skills are `review` (hint `<path>`) and `help`.
struct Fixture {
    picker: Picker,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    agent: Shared<AgentStore>,
    sent: miso_ui_store::test_support::ActionReceiver,
    _root: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let live = miso_ui_store::test_support::LiveFixture::new();
    fixture_over(live.store(), live.receiver())
}

/// A Picker over `agent`, whose Commands arrive on `sent`.
fn fixture_over(agent: AgentStore, sent: miso_ui_store::test_support::ActionReceiver) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let skills = Arc::new(miso_ui_store::test_support::skill_catalog(
        root.path(),
        &[("review", "argument-hint: <path>\n"), ("help", "")],
    ));
    let agent = Shared::new(agent);
    let ui = Shared::new(UiStore::default());
    let (provider_table, model_names) = test_model_sources();
    ui.borrow_mut().dispatch(UiAction::ProviderModels {
        provider_table,
        model_names,
    });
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

/// The Picks remembered in `dir`.
fn picks_in(dir: &Path) -> PickStores {
    PickStores {
        commands: Picks::at(dir.join("command-picks.json")),
        files: Picks::at(dir.join("file-picks.json")),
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

    /// A `/reload` that keeps the Skills, after which Picks are remembered in `dir`.
    fn reloads_with_picks_in(&mut self, dir: &Path) {
        let skills = self.picker.skills.clone();
        let startup = StartupSelectionMetadata {
            picks: Some(picks_in(dir)),
            ..StartupSelectionMetadata::default()
        };
        self.picker.reload(skills, startup, Arc::default());
    }

    /// The Provider Table and model names the picker and `/config` list models from.
    fn with_model_sources(self, provider_table: ProviderTable, model_names: ModelNames) -> Self {
        self.ui.borrow_mut().dispatch(UiAction::ProviderModels {
            provider_table,
            model_names,
        });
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

    /// The Daemon finds `paths` for the latest search; the next event takes them in.
    fn finds(&mut self, paths: &[&str]) {
        self.sent.finds_files(paths);
        self.agent.borrow_mut().drain_inbound();
        self.event();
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
        self.drawn_at(60, 14)
    }

    /// What the Picker draws in a terminal `width` wide and `height` tall, one row per line.
    fn drawn_at(&mut self, width: u16, height: u16) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| self.picker.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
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
mod file_preview;
mod file_tab;
mod files;
mod highlight;
mod modal;
mod models;
mod picks;
mod ranking;
mod space;
mod tab;

//! The open picker. A Composer Picker (`Commands`, `Files`) edits the draft in place and leaves
//! the Composer visible; a Modal takes input without touching the draft and hides the Composer.
//!
//! `Pickers` owns the open picker, the File Reference search that feeds the Files picker and the
//! per-kind rules (Help `q`/`?`, the Agents Space toggle, the Files query replay, what Enter does).
//! It never touches the Composer, the Agent or the terminal: every input answers with a
//! `PickerEffect` the Model carries out. The `/provider` chain (choose a provider, then one of its
//! models) is a Modal whose steps live here too.
//!
//! The open picker is the one copy of picker state: the Composer reads whether a picker is open
//! (and whether it is the Files picker) through `Pickers::route`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use super::StartupSelectionMetadata;
use super::layout::PickerFooter;
use crate::agent::definitions::AgentCatalog;
use crate::agent::protocol::ProviderEntry;
use crate::auth::CredentialStatus;
use crate::config::{ModelId, ProviderKind};
use crate::ui::realm::components::composer::PickerRoute;
use crate::ui::realm::file_reference::{FileReference, FileSearch, rank_file_references};
use crate::ui::realm::slash::catalog::command_catalog;
use crate::ui::realm::slash::{
    PickerItem, PickerKind, PickerState, mode_catalog, model_catalog, theme_catalog,
};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::Shared;
use std::cell::Ref;

/// The pickers `open` can open. The Provider Picker needs the Agent's entries, so the Model
/// opens it and it has no variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenablePicker {
    Agents,
    Commands,
    Help,
    Files,
    Models,
    Modes,
    Themes,
}

impl TryFrom<PickerKind> for OpenablePicker {
    type Error = ();

    fn try_from(kind: PickerKind) -> Result<Self, ()> {
        Ok(match kind {
            PickerKind::Agents => Self::Agents,
            PickerKind::Commands => Self::Commands,
            PickerKind::Help => Self::Help,
            PickerKind::Files => Self::Files,
            PickerKind::Models => Self::Models,
            PickerKind::Modes => Self::Modes,
            PickerKind::Themes => Self::Themes,
            PickerKind::Providers => return Err(()),
        })
    }
}

impl From<OpenablePicker> for PickerKind {
    fn from(kind: OpenablePicker) -> Self {
        match kind {
            OpenablePicker::Agents => Self::Agents,
            OpenablePicker::Commands => Self::Commands,
            OpenablePicker::Help => Self::Help,
            OpenablePicker::Files => Self::Files,
            OpenablePicker::Models => Self::Models,
            OpenablePicker::Modes => Self::Modes,
            OpenablePicker::Themes => Self::Themes,
        }
    }
}

/// What the Composer shows while the slash picker is browsing: the literal
/// query being typed, or the row last moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandPreview {
    Query,
    Selection,
}

/// What Enter does in the slash picker. Built-ins take no arguments, so they
/// run at once; Skills and unmatched queries become editable Composer text.
enum CommandChoice {
    RunBuiltin(String),
    Insert(String),
}

/// The slash picker together with the Composer draft it edits. The draft
/// exists only while the picker does, so it can always be restored. The
/// Composer opens this picker only at the start of a single-line draft, so
/// the command is inserted at index 0.
struct CommandPicker {
    state: PickerState,
    draft: String,
    preview: CommandPreview,
    /// Values of the built-in rows; every other row is a Skill.
    builtins: HashSet<String>,
}

impl CommandPicker {
    /// The command text a selection commits: the highlighted row, or the
    /// literal query when nothing matches.
    fn committed_token(&self) -> String {
        match self.state.selected_item() {
            Some(item) => format!("/{} ", item.value),
            None => format!("/{}", self.state.query()),
        }
    }

    /// What committing the current selection does.
    fn choice(&self) -> CommandChoice {
        match self.state.selected_item() {
            Some(item) if self.builtins.contains(&item.value) => {
                CommandChoice::RunBuiltin(format!("/{}", item.value))
            }
            _ => CommandChoice::Insert(self.committed_token()),
        }
    }

    /// The Composer text and cursor offset for the current browsing state.
    fn preview_text(&self) -> (String, usize) {
        let token = match self.preview {
            CommandPreview::Query => format!("/{}", self.state.query()),
            CommandPreview::Selection => self.committed_token(),
        };
        Self::compose(&token, &self.draft)
    }

    /// The command followed by the draft, separated by a space when needed,
    /// with the cursor right after the command.
    fn compose(token: &str, draft: &str) -> (String, usize) {
        let separator = if draft.is_empty() || token.ends_with(char::is_whitespace) {
            ""
        } else {
            " "
        };
        let cursor = token.chars().count() + separator.len();
        (format!("{token}{separator}{draft}"), cursor)
    }
}

/// The steps of `/provider`: choose a provider, then one of its models. Dropping the open step
/// ends the chain.
enum ProviderPicker {
    ChooseProvider {
        state: PickerState,
        entries: Vec<ProviderEntry>,
    },
    ChooseModel {
        state: PickerState,
    },
}

/// The open picker. `Provider` is the `/provider` chain, shown as a Modal.
enum ActivePicker {
    Commands(CommandPicker),
    References(PickerState),
    Modal(PickerState),
    Provider(ProviderPicker),
}

impl ActivePicker {
    fn state(&self) -> &PickerState {
        match self {
            Self::Commands(command) => &command.state,
            Self::References(state) | Self::Modal(state) => state,
            Self::Provider(
                ProviderPicker::ChooseProvider { state, .. }
                | ProviderPicker::ChooseModel { state },
            ) => state,
        }
    }

    fn state_mut(&mut self) -> &mut PickerState {
        match self {
            Self::Commands(command) => &mut command.state,
            Self::References(state) | Self::Modal(state) => state,
            Self::Provider(
                ProviderPicker::ChooseProvider { state, .. }
                | ProviderPicker::ChooseModel { state },
            ) => state,
        }
    }

    fn is_modal(&self) -> bool {
        matches!(self, Self::Modal(_) | Self::Provider(_))
    }

    /// How the Composer treats keys while this picker is open.
    fn route(&self) -> PickerRoute {
        match self {
            Self::References(_) => PickerRoute::Files,
            _ => PickerRoute::Open,
        }
    }
}

/// What the Model knows that a picker's rows are built from, read when one opens.
pub(super) struct OpenSources<'a> {
    /// The `/agents` rows, one per child in launch order; none until a child launches.
    pub agents: Vec<PickerItem>,
    pub metadata: &'a StartupSelectionMetadata,
    /// The provider of the Session's model; `None` before the first snapshot.
    pub provider: Option<ProviderKind>,
    /// The model as the picker catalog spells it.
    pub model: String,
    pub mode: String,
    pub theme: &'a str,
    /// The Composer text; a slash picker puts it back on dismissal.
    pub draft: String,
}

/// A key or paste for the open picker.
pub(super) enum PickerInput {
    Append(char),
    Paste(String),
    Backspace,
    Next,
    Previous,
    Select,
    Close,
}

/// The Composer text a slash picker shows while browsing, with the cursor offset after the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Preview {
    pub text: String,
    pub cursor: usize,
}

/// What the Model must do after a picker input. `Close`, `Insert`, `RunBuiltin` and
/// `CredentialMissing` come back with the picker already gone (its File Reference search
/// cancelled); the others leave it open, and the Model closes it when the effect succeeds.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PickerEffect {
    None,
    /// Open this provider's models, marking the Session's current model; see `open_models`.
    ChooseModels(ProviderKind),
    /// Show the slash picker's browsing state in the Composer.
    Preview(Preview),
    /// Dismissed. A slash picker hands back the draft to restore.
    Close {
        restore: Option<String>,
    },
    /// A Skill or unmatched query chosen: the Composer text and the cursor offset after the token.
    Insert {
        text: String,
        cursor: usize,
    },
    /// A built-in chosen: send `text` to the Agent and keep the user's `draft` in the Composer.
    RunBuiltin {
        text: String,
        draft: String,
    },
    SetModel(ModelId),
    SetMode(String),
    ApplyTheme(String),
    /// Open this child session in the Agent Inspector.
    Inspect(uuid::Uuid),
    /// Show or hide this child in the viewport, then refresh the Agents rows.
    ToggleAgent(uuid::Uuid),
    /// Replace the `@` token in the Composer with this path.
    InsertReference(String),
    /// Enter on a provider with no credential: tell the user why. The picker is already gone.
    CredentialMissing(String),
}

/// The open picker as the layout and the draw see it.
pub(super) struct ShownPicker<'a>(Ref<'a, ActivePicker>);

impl ShownPicker<'_> {
    pub(super) fn state(&self) -> &PickerState {
        self.0.state()
    }

    /// A Modal hides the Composer, so nothing looks ready for typing while it owns the keys.
    pub(super) fn modal(&self) -> bool {
        self.0.is_modal()
    }

    /// The rows the picker takes from the layout.
    pub(super) fn footer(&self) -> PickerFooter {
        let state = self.state();
        PickerFooter {
            modal: self.modal(),
            body_rows: match state.kind() {
                PickerKind::Help => 3,
                _ => u16::try_from(state.visible_items().len().max(1)).unwrap_or(u16::MAX),
            },
        }
    }
}

pub(super) struct Pickers {
    /// Shared so the Composer can read whether a picker is open; this is the only copy.
    active: Shared<Option<ActivePicker>>,
    file_references: Vec<FileReference>,
    agent_catalog: Option<Arc<AgentCatalog>>,
    file_search: FileSearch,
    /// Where a finished File Reference search reports.
    background: UnboundedSender<UiMsg>,
}

impl Pickers {
    pub(super) fn new(spawn_file_search: bool, background: UnboundedSender<UiMsg>) -> Self {
        Self {
            active: Shared::new(None),
            file_references: Vec::new(),
            agent_catalog: None,
            file_search: FileSearch::new(spawn_file_search),
            background,
        }
    }

    pub(super) fn set_agent_catalog(&mut self, catalog: Arc<AgentCatalog>) {
        self.agent_catalog = Some(catalog);
    }

    pub(super) fn is_open(&self) -> bool {
        self.active.borrow().is_some()
    }

    /// A reader of how the Composer should route keys, for the Composer to call as keys arrive.
    pub(super) fn route(&self) -> impl Fn() -> PickerRoute + 'static {
        let active = self.active.clone();
        move || {
            active
                .borrow()
                .as_ref()
                .map_or(PickerRoute::Closed, ActivePicker::route)
        }
    }

    pub(super) fn shown(&self) -> Option<ShownPicker<'_>> {
        Ref::filter_map(self.active.borrow(), Option::as_ref)
            .ok()
            .map(ShownPicker)
    }

    #[cfg(test)]
    pub(super) fn file_search(&self) -> &FileSearch {
        &self.file_search
    }

    fn kind(&self) -> Option<PickerKind> {
        self.active
            .borrow()
            .as_ref()
            .map(|active| active.state().kind())
    }

    /// Opens `kind`, replacing any open picker. Nothing opens for the Provider Picker or for
    /// Agents without children, which would be an empty list.
    pub(super) fn open(&mut self, kind: PickerKind, sources: OpenSources<'_>) -> PickerEffect {
        let Ok(kind) = OpenablePicker::try_from(kind) else {
            return PickerEffect::None;
        };
        if kind == OpenablePicker::Agents && sources.agents.is_empty() {
            return PickerEffect::None;
        }
        let mut builtins = HashSet::new();
        let items = match kind {
            OpenablePicker::Commands => {
                let catalog = command_catalog(&sources.metadata.skills);
                builtins = catalog.builtins;
                catalog.items
            }
            OpenablePicker::Help => Vec::new(),
            OpenablePicker::Agents => sources.agents,
            OpenablePicker::Files => {
                self.start_search(sources.metadata);
                let mut items = self.file_items("");
                items.push(PickerItem::new("", "scanning files", ""));
                items
            }
            OpenablePicker::Models => model_catalog(
                sources
                    .provider
                    .map_or(sources.metadata.provider_profile.as_str(), |p| p.as_str()),
                &sources.model,
            ),
            OpenablePicker::Modes => mode_catalog(&sources.metadata.modes, &sources.mode),
            OpenablePicker::Themes => theme_catalog(sources.theme),
        };

        let state = PickerState::new(kind.into(), items);
        *self.active.borrow_mut() = Some(match kind {
            OpenablePicker::Commands => ActivePicker::Commands(CommandPicker {
                state,
                draft: sources.draft,
                preview: CommandPreview::Query,
                builtins,
            }),
            OpenablePicker::Files => ActivePicker::References(state),
            OpenablePicker::Help
            | OpenablePicker::Agents
            | OpenablePicker::Models
            | OpenablePicker::Modes
            | OpenablePicker::Themes => ActivePicker::Modal(state),
        });
        self.preview_effect(CommandPreview::Query)
    }

    pub(super) fn input(&mut self, input: PickerInput) -> PickerEffect {
        match input {
            PickerInput::Append(ch) => self.append(ch),
            PickerInput::Paste(text) => self.paste(text),
            PickerInput::Backspace => self.backspace(),
            PickerInput::Next => self.step(PickerState::select_next),
            PickerInput::Previous => self.step(PickerState::select_previous),
            PickerInput::Select => self.select(),
            PickerInput::Close => self.close(),
        }
    }

    /// A File Reference search delivered `files`. Only the latest search counts, and only while
    /// the Files picker is still open: its rows are rebuilt with the query typed so far.
    pub(super) fn search_finished(&mut self, generation: u64, files: Vec<FileReference>) {
        let Some(files) = self.file_search.finished(generation, files) else {
            return;
        };
        if self.kind() != Some(PickerKind::Files) {
            return;
        }
        self.file_references = files;
        let query = self.query();
        self.refresh_files(query);
    }

    /// Replaces the Agents rows, if that picker is open.
    pub(super) fn refresh_agents(&mut self, items: impl FnOnce() -> Vec<PickerItem>) {
        if self.kind() == Some(PickerKind::Agents)
            && let Some(active) = self.active.borrow_mut().as_mut()
        {
            active.state_mut().replace_items(items());
        }
    }

    /// Opens the `/provider` chain on the Agent's `entries`.
    pub(super) fn open_providers(&mut self, entries: Vec<ProviderEntry>) {
        let items = entries
            .iter()
            .map(|entry| {
                let description = match &entry.status {
                    CredentialStatus::Available => "Credential available".to_string(),
                    CredentialStatus::Missing { hint } => format!("No credential: {hint}"),
                };
                PickerItem::new(
                    entry.provider.as_str(),
                    entry.provider.as_str(),
                    description,
                )
                .current(entry.current)
            })
            .collect();
        *self.active.borrow_mut() = Some(ActivePicker::Provider(ProviderPicker::ChooseProvider {
            state: PickerState::new(PickerKind::Providers, items),
            entries,
        }));
    }

    /// Moves the `/provider` chain on to `provider`'s models. `current` is the Session's model
    /// when it belongs to `provider`, else empty, so only its own catalog marks a current row.
    pub(super) fn open_models(&mut self, provider: ProviderKind, current: &str) {
        let state = PickerState::new(
            PickerKind::Models,
            model_catalog(provider.as_str(), current),
        );
        *self.active.borrow_mut() = Some(ActivePicker::Provider(ProviderPicker::ChooseModel {
            state,
        }));
    }

    /// The highlighted row of the open picker.
    pub(super) fn selected_item(&self) -> Option<PickerItem> {
        self.active
            .borrow()
            .as_ref()
            .and_then(|active| active.state().selected_item().cloned())
    }

    fn query(&self) -> String {
        self.active
            .borrow()
            .as_ref()
            .map(|active| active.state().query().to_string())
            .unwrap_or_default()
    }

    fn preview(&mut self, preview: CommandPreview) -> Option<Preview> {
        let mut active = self.active.borrow_mut();
        let Some(ActivePicker::Commands(command)) = active.as_mut() else {
            return None;
        };
        command.preview = preview;
        let (text, cursor) = command.preview_text();
        Some(Preview { text, cursor })
    }

    fn preview_effect(&mut self, preview: CommandPreview) -> PickerEffect {
        self.preview(preview)
            .map_or(PickerEffect::None, PickerEffect::Preview)
    }

    fn close(&mut self) -> PickerEffect {
        let taken = self.active.borrow_mut().take();
        let restore = match taken {
            Some(ActivePicker::Commands(command)) => Some(command.draft),
            Some(other) => {
                if other.state().kind() == PickerKind::Files {
                    self.file_search.cancel();
                }
                None
            }
            None => None,
        };
        PickerEffect::Close { restore }
    }

    fn append(&mut self, ch: char) -> PickerEffect {
        match self.kind() {
            // Help has nothing to select or filter, so its keys only dismiss it.
            Some(PickerKind::Help) => {
                return if matches!(ch, 'q' | '?') {
                    self.close()
                } else {
                    PickerEffect::None
                };
            }
            Some(PickerKind::Agents) if ch == ' ' => {
                return self
                    .selected_item()
                    .and_then(|item| item.value.parse::<uuid::Uuid>().ok())
                    .map_or(PickerEffect::None, PickerEffect::ToggleAgent);
            }
            Some(PickerKind::Files) => {
                let mut query = self.query();
                query.push(ch);
                self.refresh_files(query);
                return PickerEffect::None;
            }
            _ => {}
        }
        if let Some(active) = self.active.borrow_mut().as_mut() {
            active.state_mut().append_query(ch);
        }
        self.preview_effect(CommandPreview::Query)
    }

    fn backspace(&mut self) -> PickerEffect {
        let empty_command_query = matches!(
            self.active.borrow().as_ref(),
            Some(ActivePicker::Commands(command)) if command.state.query().is_empty()
        );
        if empty_command_query {
            // Backspacing past the `/` cancels like Escape and restores the draft.
            return self.close();
        }
        match self.kind() {
            Some(PickerKind::Files) => {
                let mut query = self.query();
                query.pop();
                self.refresh_files(query);
                PickerEffect::None
            }
            Some(PickerKind::Help) => PickerEffect::None,
            _ => {
                if let Some(active) = self.active.borrow_mut().as_mut() {
                    active.state_mut().pop_query();
                }
                self.preview_effect(CommandPreview::Query)
            }
        }
    }

    fn paste(&mut self, text: String) -> PickerEffect {
        if self.kind() == Some(PickerKind::Files) {
            let mut query = self.query();
            query.push_str(&text);
            self.refresh_files(query);
        }
        PickerEffect::None
    }

    fn step(&mut self, move_selection: fn(&mut PickerState)) -> PickerEffect {
        if self.kind() != Some(PickerKind::Help)
            && let Some(active) = self.active.borrow_mut().as_mut()
        {
            move_selection(active.state_mut());
        }
        self.preview_effect(CommandPreview::Selection)
    }

    fn select(&mut self) -> PickerEffect {
        let selected = self.selected_item();
        let kind = match self.active.borrow().as_ref() {
            None => return PickerEffect::None,
            Some(ActivePicker::Provider(_)) => None,
            Some(ActivePicker::Commands(_)) => Some(OpenablePicker::Commands),
            Some(active) => match OpenablePicker::try_from(active.state().kind()) {
                Ok(kind) => Some(kind),
                Err(()) => return PickerEffect::None,
            },
        };
        let Some(kind) = kind else {
            return self.select_provider(selected);
        };
        match (kind, selected) {
            (OpenablePicker::Agents, item) => item
                .and_then(|item| item.value.parse().ok())
                .map_or_else(|| self.close(), PickerEffect::Inspect),
            (OpenablePicker::Commands, _) => self.commit_command(),
            (OpenablePicker::Models, Some(item)) => item
                .value
                .parse()
                .map_or(PickerEffect::None, PickerEffect::SetModel),
            (OpenablePicker::Modes, Some(item)) => PickerEffect::SetMode(item.value),
            (OpenablePicker::Themes, Some(item)) => PickerEffect::ApplyTheme(item.value),
            (OpenablePicker::Files, Some(item)) if !item.value.is_empty() => {
                PickerEffect::InsertReference(item.value)
            }
            (OpenablePicker::Help | OpenablePicker::Files, _) => self.close(),
            (OpenablePicker::Models | OpenablePicker::Modes | OpenablePicker::Themes, None) => {
                PickerEffect::None
            }
        }
    }

    fn commit_command(&mut self) -> PickerEffect {
        let taken = self.active.borrow_mut().take();
        let Some(ActivePicker::Commands(command)) = taken else {
            return PickerEffect::None;
        };
        match command.choice() {
            CommandChoice::Insert(token) => {
                let (text, cursor) = CommandPicker::compose(&token, &command.draft);
                PickerEffect::Insert { text, cursor }
            }
            CommandChoice::RunBuiltin(text) => PickerEffect::RunBuiltin {
                text,
                draft: command.draft,
            },
        }
    }

    /// Agents first, then files, as the `@` token ranks them. `./query` names a file only.
    fn file_items(&self, query: &str) -> Vec<PickerItem> {
        let catalog = self.agent_catalog.as_deref();
        let mut ranked = catalog
            .into_iter()
            .flat_map(|catalog| catalog.definitions())
            .filter(|agent| {
                !query.starts_with("./")
                    && agent.name.to_lowercase().contains(&query.to_lowercase())
            })
            .map(|agent| {
                let mut item = PickerItem::new(&agent.name, &agent.name, "agent");
                item.agent_badge = Some((agent.name.clone(), agent.color));
                item
            })
            .collect::<Vec<_>>();
        ranked.extend(
            rank_file_references(
                &self.file_references,
                query.strip_prefix("./").unwrap_or(query),
            )
            .into_iter()
            .map(|file| {
                let value = if crate::agent::file_reference::is_agent_reference(&file.path, catalog)
                {
                    format!("./{}", file.path)
                } else {
                    file.path.clone()
                };
                PickerItem::new(value, file.path, "file")
            }),
        );
        ranked
    }

    fn start_search(&mut self, metadata: &StartupSelectionMetadata) {
        self.file_references.clear();
        let root = PathBuf::from(&metadata.current_working_directory);
        let git_timeout = Duration::from_millis(metadata.file_reference_git_timeout_ms);
        let tx = self.background.clone();
        self.file_search
            .start(root, git_timeout, move |generation, files| {
                let _ = tx.send(UiMsg::FileReferenceSearchFinished { generation, files });
            });
    }

    /// Rebuilds the Files rows for `query` and replays it, so the ranking and the typed query agree.
    fn refresh_files(&mut self, query: String) {
        let items = self.file_items(&query);
        let mut state = PickerState::new(PickerKind::Files, items);
        for ch in query.chars() {
            state.append_query(ch);
        }
        *self.active.borrow_mut() = Some(ActivePicker::References(state));
    }

    /// Enter in the `/provider` chain: a provider with a credential opens its models, one without
    /// says why, and a model is chosen.
    fn select_provider(&mut self, selected: Option<PickerItem>) -> PickerEffect {
        let Some(item) = selected else {
            return PickerEffect::None;
        };
        let mut active = self.active.borrow_mut();
        let Some(ActivePicker::Provider(step)) = active.as_mut() else {
            return PickerEffect::None;
        };
        match step {
            ProviderPicker::ChooseProvider { entries, .. } => {
                let Some(entry) = entries
                    .iter()
                    .find(|entry| entry.provider.as_str() == item.value)
                else {
                    return PickerEffect::None;
                };
                let provider = entry.provider;
                match &entry.status {
                    CredentialStatus::Missing { hint } => {
                        let message = format!("{provider} has no credential: {hint}");
                        *active = None;
                        PickerEffect::CredentialMissing(message)
                    }
                    CredentialStatus::Available => PickerEffect::ChooseModels(provider),
                }
            }
            ProviderPicker::ChooseModel { .. } => item
                .value
                .parse::<ModelId>()
                .map_or(PickerEffect::None, PickerEffect::SetModel),
        }
    }
}

#[cfg(test)]
mod tests;

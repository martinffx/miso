//! The pickers the Model still holds, all Modals: they take input without touching the draft and
//! hide the Composer. The Command Picker and the File Reference picker are the Picker
//! component's (`components/picker.rs`).
//!
//! `Pickers` owns the open picker and the per-kind rules (Help `q`/`?`, the Agents Space toggle,
//! what Enter does). It never touches the Composer, the Agent or the terminal: every input
//! answers with a `PickerEffect` the Model carries out. The `/provider` chain (choose a provider,
//! then one of its models) is a Modal whose steps live here too.
//!
//! The open picker is the one copy of picker state: the Composer reads whether a picker is open
//! through `Pickers::route`.

use super::StartupSelectionMetadata;
use super::layout::PickerFooter;
use crate::agent::protocol::ProviderEntry;
use crate::auth::CredentialStatus;
use crate::config::{ModelId, ProviderKind};
use crate::ui::realm::components::composer::PickerRoute;
use crate::ui::realm::slash::{
    PickerItem, PickerKind, PickerState, mode_catalog, model_catalog, theme_catalog,
};
use crate::ui::store::Shared;
use std::cell::Ref;

/// The pickers `open` can open. The Provider Picker needs the Agent's entries, so the Model
/// opens it and it has no variant here; the Command and File Reference pickers are not held here
/// at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenablePicker {
    Agents,
    Help,
    Models,
    Modes,
    Themes,
}

impl TryFrom<PickerKind> for OpenablePicker {
    type Error = ();

    fn try_from(kind: PickerKind) -> Result<Self, ()> {
        Ok(match kind {
            PickerKind::Agents => Self::Agents,
            PickerKind::Help => Self::Help,
            PickerKind::Models => Self::Models,
            PickerKind::Modes => Self::Modes,
            PickerKind::Themes => Self::Themes,
            PickerKind::Commands | PickerKind::Files | PickerKind::Providers => return Err(()),
        })
    }
}

impl From<OpenablePicker> for PickerKind {
    fn from(kind: OpenablePicker) -> Self {
        match kind {
            OpenablePicker::Agents => Self::Agents,
            OpenablePicker::Help => Self::Help,
            OpenablePicker::Models => Self::Models,
            OpenablePicker::Modes => Self::Modes,
            OpenablePicker::Themes => Self::Themes,
        }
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
    Modal(PickerState),
    Provider(ProviderPicker),
}

impl ActivePicker {
    fn state(&self) -> &PickerState {
        match self {
            Self::Modal(state) => state,
            Self::Provider(
                ProviderPicker::ChooseProvider { state, .. }
                | ProviderPicker::ChooseModel { state },
            ) => state,
        }
    }

    fn state_mut(&mut self) -> &mut PickerState {
        match self {
            Self::Modal(state) => state,
            Self::Provider(
                ProviderPicker::ChooseProvider { state, .. }
                | ProviderPicker::ChooseModel { state },
            ) => state,
        }
    }

    fn is_modal(&self) -> bool {
        matches!(self, Self::Modal(_) | Self::Provider(_))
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
}

/// A key or paste for the open picker.
pub(super) enum PickerInput {
    Append(char),
    Backspace,
    Next,
    Previous,
    Select,
    Close,
}

/// What the Model must do after a picker input. `Close` and `CredentialMissing` come back with
/// the picker already gone; the others leave it open, and the Model closes it when the effect
/// succeeds.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PickerEffect {
    None,
    /// Open this provider's models, marking the Session's current model; see `open_models`.
    ChooseModels(ProviderKind),
    /// Dismissed.
    Close,
    SetModel(ModelId),
    SetMode(String),
    ApplyTheme(String),
    /// Open this child session in the Agent Inspector.
    Inspect(uuid::Uuid),
    /// Show or hide this child in the viewport, then refresh the Agents rows.
    ToggleAgent(uuid::Uuid),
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
}

impl Pickers {
    pub(super) fn new() -> Self {
        Self {
            active: Shared::new(None),
        }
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
                .map_or(PickerRoute::Closed, |_| PickerRoute::Open)
        }
    }

    pub(super) fn shown(&self) -> Option<ShownPicker<'_>> {
        Ref::filter_map(self.active.borrow(), Option::as_ref)
            .ok()
            .map(ShownPicker)
    }

    fn kind(&self) -> Option<PickerKind> {
        self.active
            .borrow()
            .as_ref()
            .map(|active| active.state().kind())
    }

    /// Opens `kind`, replacing any open picker. Nothing opens for the Provider Picker, the
    /// Command and File Reference pickers or Agents without children, which would be an empty
    /// list.
    pub(super) fn open(&mut self, kind: PickerKind, sources: OpenSources<'_>) -> PickerEffect {
        let Ok(kind) = OpenablePicker::try_from(kind) else {
            return PickerEffect::None;
        };
        if kind == OpenablePicker::Agents && sources.agents.is_empty() {
            return PickerEffect::None;
        }
        let items = match kind {
            OpenablePicker::Help => Vec::new(),
            OpenablePicker::Agents => sources.agents,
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
        *self.active.borrow_mut() = Some(ActivePicker::Modal(state));
        PickerEffect::None
    }

    pub(super) fn input(&mut self, input: PickerInput) -> PickerEffect {
        match input {
            PickerInput::Append(ch) => self.append(ch),
            PickerInput::Backspace => self.backspace(),
            PickerInput::Next => self.step(PickerState::select_next),
            PickerInput::Previous => self.step(PickerState::select_previous),
            PickerInput::Select => self.select(),
            PickerInput::Close => self.close(),
        }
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

    fn close(&mut self) -> PickerEffect {
        self.active.borrow_mut().take();
        PickerEffect::Close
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
            _ => {}
        }
        if let Some(active) = self.active.borrow_mut().as_mut() {
            active.state_mut().append_query(ch);
        }
        PickerEffect::None
    }

    fn backspace(&mut self) -> PickerEffect {
        match self.kind() {
            Some(PickerKind::Help) => PickerEffect::None,
            _ => {
                if let Some(active) = self.active.borrow_mut().as_mut() {
                    active.state_mut().pop_query();
                }
                PickerEffect::None
            }
        }
    }

    fn step(&mut self, move_selection: fn(&mut PickerState)) -> PickerEffect {
        if self.kind() != Some(PickerKind::Help)
            && let Some(active) = self.active.borrow_mut().as_mut()
        {
            move_selection(active.state_mut());
        }
        PickerEffect::None
    }

    fn select(&mut self) -> PickerEffect {
        let selected = self.selected_item();
        let kind = match self.active.borrow().as_ref() {
            None => return PickerEffect::None,
            Some(ActivePicker::Provider(_)) => None,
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
            (OpenablePicker::Models, Some(item)) => item
                .value
                .parse()
                .map_or(PickerEffect::None, PickerEffect::SetModel),
            (OpenablePicker::Modes, Some(item)) => PickerEffect::SetMode(item.value),
            (OpenablePicker::Themes, Some(item)) => PickerEffect::ApplyTheme(item.value),
            (OpenablePicker::Help, _) => self.close(),
            (OpenablePicker::Models | OpenablePicker::Modes | OpenablePicker::Themes, None) => {
                PickerEffect::None
            }
        }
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

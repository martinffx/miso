//! The Modal pickers: Help, Agents, Models, Modes, Themes and Providers. A Modal takes the keys
//! from the derived Screen and hides the Composer, so it reads its own keys and never touches
//! the draft. What a choice does it does itself, through the stores: the Agent Store sends
//! `SetModel` and `SetMode`, the UI Store holds the theme, the hidden children and the inspected
//! child.
//!
//! `/provider` is a chain: choose a provider, then one of its models. Escape drops the whole
//! chain.

use super::{Open, Picker};
use crate::agent::protocol::ProviderEntry;
use crate::auth::CredentialStatus;
use crate::config::{ModelId, OPENAI_OAUTH_PROVIDER, ProviderKind};
use crate::ui::realm::agents::{picker_items, toggle_hidden};
use crate::ui::realm::slash::catalog::picker_model_name;
use crate::ui::realm::slash::{
    ModeCatalogEntry, PickerItem, PickerKind, PickerState, mode_catalog, model_catalog,
    theme_catalog,
};
use crate::ui::store::agent::{awaiting, mode, model_name, prompt_head};
use crate::ui::store::screen::waiting_prompt;
use crate::ui::store::turn::{TurnAction, TurnInputs, TurnOverride, TurnSummary};
use crate::ui::store::ui::{ActiveTheme, UiAction, picker_providers};
use std::sync::Arc;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

/// What the Modals start from until the Agent publishes a Session: the run's provider profile,
/// model and mode, and the modes it offers.
#[derive(Debug, Clone)]
pub(crate) struct ModalStartup {
    pub provider_profile: String,
    pub current_model: String,
    pub current_mode: String,
    pub modes: Vec<ModeCatalogEntry>,
}

impl Default for ModalStartup {
    fn default() -> Self {
        Self {
            provider_profile: OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "openai/gpt-5.5".to_string(),
            current_mode: "code".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
        }
    }
}

/// The open Modal. At most one picker is open, and a Modal has no draft to put back.
pub(super) enum Modal {
    /// Help, Models, Modes or Themes: a list to choose from.
    Catalog(PickerState),
    /// The children, with the rows as last built, so a refresh replaces them only when they
    /// changed.
    Agents {
        state: PickerState,
        rows: Vec<PickerItem>,
    },
    /// The first step of `/provider`: the providers to choose from.
    Providers {
        state: PickerState,
        entries: Arc<Vec<ProviderEntry>>,
    },
    /// The second step of `/provider`: the models of the provider chosen. The UI Store's request
    /// stays Providers.
    ProviderModels(PickerState),
}

impl Modal {
    pub(super) fn state(&self) -> &PickerState {
        match self {
            Self::Catalog(state)
            | Self::Agents { state, .. }
            | Self::Providers { state, .. }
            | Self::ProviderModels(state) => state,
        }
    }

    fn state_mut(&mut self) -> &mut PickerState {
        match self {
            Self::Catalog(state)
            | Self::Agents { state, .. }
            | Self::Providers { state, .. }
            | Self::ProviderModels(state) => state,
        }
    }

    /// The kind the UI Store's request names.
    pub(super) fn requested(&self) -> PickerKind {
        match self {
            Self::Providers { .. } | Self::ProviderModels(_) => PickerKind::Providers,
            Self::Catalog(state) | Self::Agents { state, .. } => state.kind(),
        }
    }

    /// Moves the highlight; Help has none.
    pub(super) fn step(&mut self, move_selection: fn(&mut PickerState)) {
        if self.state().kind() != PickerKind::Help {
            move_selection(self.state_mut());
        }
    }

    /// The rows the Modal takes from the layout: Help has a fixed body, the others a row per match.
    pub(super) fn rows(&self) -> u16 {
        match self.state().kind() {
            PickerKind::Help => 3,
            _ => u16::try_from(self.state().visible_items().len().max(1)).unwrap_or(u16::MAX),
        }
    }
}

impl Picker {
    /// Whether a submission awaits an answer or a prompt waits: the prompt owns the keys, and a
    /// picker opened now would sit under it or hide it.
    pub(super) fn blocked(&self) -> bool {
        let agent = self.agent.borrow();
        awaiting(agent.state()).is_some()
            || waiting_prompt(prompt_head(agent.state()).as_ref()).is_some()
    }

    /// Opens the Modal `kind`, replacing any picker open. Nothing opens for Agents with no
    /// children (an empty list) and for Providers with no list.
    pub(super) fn open_modal(&mut self, kind: PickerKind) {
        let modal = match kind {
            PickerKind::Help => Modal::Catalog(PickerState::new(kind, Vec::new())),
            PickerKind::Agents => {
                let rows = self.agent_rows();
                if rows.is_empty() {
                    return;
                }
                Modal::Agents {
                    state: PickerState::new(kind, rows.clone()),
                    rows,
                }
            }
            PickerKind::Models => {
                let provider = self
                    .current_provider()
                    .map_or(self.startup.provider_profile.clone(), |provider| {
                        provider.as_str().to_string()
                    });
                let items = model_catalog(&provider, &self.picker_model_name());
                Modal::Catalog(PickerState::new(kind, items))
            }
            PickerKind::Modes => {
                let current = mode(&self.agent.borrow(), &self.startup.current_mode);
                let items = mode_catalog(&self.startup.modes, &current);
                Modal::Catalog(PickerState::new(kind, items))
            }
            PickerKind::Themes => {
                let name = self.ui.borrow().select(|ui| ui.theme.name);
                Modal::Catalog(PickerState::new(kind, theme_catalog(name)))
            }
            PickerKind::Providers => {
                let Some(entries) = self.ui.borrow().select(picker_providers) else {
                    return;
                };
                Modal::Providers {
                    state: PickerState::new(kind, provider_rows(&entries)),
                    entries,
                }
            }
            PickerKind::Commands | PickerKind::Files => return,
        };
        self.open = Some(Open::Modal(modal));
    }

    /// A key for the open Modal: Esc and Ctrl-C close it, Enter chooses, Up, Down, Ctrl-P and
    /// Ctrl-N move, Backspace and characters edit its filter. Any other key does nothing.
    pub(super) fn modal_key(&mut self, key: &KeyEvent) {
        if !matches!(self.open, Some(Open::Modal(_))) {
            return;
        }
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let is_modified = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            Key::Char('c' | 'C') if is_ctrl => self.close(),
            Key::Enter if !is_modified => self.select(),
            Key::Esc => self.close(),
            Key::Up => self.step(PickerState::select_previous),
            Key::Char('p' | 'P') if is_ctrl => self.step(PickerState::select_previous),
            Key::Down => self.step(PickerState::select_next),
            Key::Char('n' | 'N') if is_ctrl => self.step(PickerState::select_next),
            Key::Backspace => self.modal_backspace(),
            Key::Char(ch) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                self.modal_append(ch);
            }
            _ => {}
        }
    }

    /// A character for the Modal: Help closes on `q` or `?` and has nothing to filter; the Agents
    /// picker toggles the highlighted child on Space; the rest filter.
    fn modal_append(&mut self, ch: char) {
        let Some(Open::Modal(modal)) = self.open.as_mut() else {
            return;
        };
        match modal.state().kind() {
            PickerKind::Help => {
                if matches!(ch, 'q' | '?') {
                    self.close();
                }
            }
            PickerKind::Agents if ch == ' ' => {
                let child = modal
                    .state()
                    .selected_item()
                    .and_then(|item| item.value.parse::<uuid::Uuid>().ok());
                if let Some(child) = child
                    && toggle_hidden(&self.agent, &self.ui, child)
                {
                    self.refresh_agents();
                }
            }
            // (h) The filter works at the input limit: the Composer no longer pre-filters it.
            _ => modal.state_mut().append_query(ch),
        }
    }

    fn modal_backspace(&mut self) {
        if let Some(Open::Modal(modal)) = self.open.as_mut()
            && modal.state().kind() != PickerKind::Help
        {
            modal.state_mut().pop_query();
        }
    }

    /// Enter in the open Modal.
    pub(super) fn select_modal(&mut self) {
        let Some(Open::Modal(modal)) = &self.open else {
            return;
        };
        let selected = modal.state().selected_item().cloned();
        match (modal.state().kind(), selected) {
            (PickerKind::Help, _) => self.close(),
            (PickerKind::Agents, item) => {
                self.close();
                if let Some(child) = item.and_then(|item| item.value.parse().ok()) {
                    self.ui
                        .borrow_mut()
                        .dispatch(UiAction::Inspect(Some(child)));
                }
            }
            (PickerKind::Models, Some(item)) => {
                if let Ok(model) = item.value.parse() {
                    self.set_model(model);
                }
            }
            (PickerKind::Modes, Some(item)) => {
                if self.agent.borrow_mut().set_mode(item.value) {
                    self.close();
                }
            }
            (PickerKind::Themes, Some(item)) => {
                let active = ActiveTheme::named(&item.value);
                self.ui
                    .borrow_mut()
                    .dispatch(UiAction::Theme(Box::new(active)));
                self.close();
            }
            (PickerKind::Providers, Some(item)) => self.select_provider(&item.value),
            _ => {}
        }
    }

    /// Sends `SetModel` and closes. A same-provider pick shows at once; a cross-provider one
    /// waits for the Agent's Session, so the Status Bar never names a model the Agent has not
    /// switched to.
    fn set_model(&mut self, model: ModelId) {
        let startup_provider = self.current_provider();
        if self.agent.borrow_mut().set_model(model, startup_provider) {
            self.close();
        }
    }

    /// Enter on provider `value` in the chain: a provider with a credential moves on to its
    /// models, one without ends the chain and says why.
    fn select_provider(&mut self, value: &str) {
        let Some(Open::Modal(Modal::Providers { entries, .. })) = &self.open else {
            return;
        };
        let Some(entry) = entries
            .iter()
            .find(|entry| entry.provider.as_str() == value)
        else {
            return;
        };
        let provider = entry.provider;
        match &entry.status {
            CredentialStatus::Missing { hint } => {
                let message = format!("{provider} has no credential: {hint}");
                self.close();
                self.write_turn(TurnSummary::Error(message));
            }
            CredentialStatus::Available => {
                // Another provider's current model is not in this catalog.
                let current = if self.current_provider() == Some(provider) {
                    self.picker_model_name()
                } else {
                    String::new()
                };
                let items = model_catalog(provider.as_str(), &current);
                self.open = Some(Open::Modal(Modal::ProviderModels(PickerState::new(
                    PickerKind::Models,
                    items,
                ))));
            }
        }
    }

    /// Replaces the Agents rows when the children or the hidden set changed them.
    pub(super) fn refresh_agents(&mut self) {
        if !matches!(&self.open, Some(Open::Modal(Modal::Agents { .. }))) {
            return;
        }
        let latest = self.agent_rows();
        if let Some(Open::Modal(Modal::Agents { state, rows })) = self.open.as_mut()
            && *rows != latest
        {
            state.replace_items(latest.clone());
            *rows = latest;
        }
    }

    /// The `/agents` rows: the Agent Store's children shown with the UI Store's hidden set.
    fn agent_rows(&self) -> Vec<PickerItem> {
        let agent = self.agent.borrow();
        self.ui
            .borrow()
            .select(|ui| picker_items(agent.state(), ui))
    }

    /// The provider of the Session's model; the startup profile's before the first Session.
    fn current_provider(&self) -> Option<ProviderKind> {
        match self.agent.borrow().root() {
            Some(session) => Some(session.settings().model.provider()),
            None => ProviderKind::parse(&self.startup.provider_profile).ok(),
        }
    }

    /// The Model ID in force as the picker catalog spells it.
    fn picker_model_name(&self) -> String {
        model_name(
            &self.agent.borrow(),
            &self.startup.current_model,
            picker_model_name,
        )
    }

    /// The UI shows `summary` until the turn's inputs change.
    fn write_turn(&mut self, summary: TurnSummary) {
        let inputs = self.agent.borrow().select(TurnInputs::of);
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Override(TurnOverride {
                summary,
                inputs,
            })));
    }
}

fn provider_rows(entries: &[ProviderEntry]) -> Vec<PickerItem> {
    entries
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
        .collect()
}

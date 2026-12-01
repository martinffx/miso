//! The Modal pickers: Help, Agents, Models, Modes, Themes and Providers. A Modal takes the keys
//! from the derived Screen and hides the Composer, so it reads its own keys and never touches
//! the draft. What a choice does it does itself, through the stores: the Agent Store sends
//! `SetModel` and `SetMode`, the UI Store holds the theme, the hidden children and the inspected
//! child.
//!
//! `/provider` is a chain: choose a provider, then one of its models. Escape drops the whole
//! chain.

use super::{Open, Picker, picker_key};
use crate::agent::protocol::ProviderEntry;
use crate::auth::CredentialStatus;
use crate::config::{ModelId, ProviderKind};
use crate::ui::realm::agents::{picker_items, toggle_hidden};
use crate::ui::realm::components::text_editor::EditAction;
use crate::ui::realm::slash::catalog::picker_model_name;
use crate::ui::realm::slash::{
    PickerItem, PickerKind, PickerState, mode_catalog, model_catalog, theme_catalog,
};
use crate::ui::store::agent::{ChildrenSlice, children_slice, mode, model_name};
use crate::ui::store::turn::{TurnSummary, write_turn};
use crate::ui::store::ui::{ActiveTheme, UiAction, hidden_children, picker_providers};
use std::sync::Arc;
use tuirealm::event::KeyEvent;

/// What the `/agents` rows are built from: the Agent Store's children slice, compared by
/// pointer, and the UI Store's hidden set, compared by value.
pub(super) struct AgentInputs {
    children: Arc<ChildrenSlice>,
    hidden: imbl::HashSet<uuid::Uuid>,
}

impl AgentInputs {
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.children, &other.children) && self.hidden == other.hidden
    }
}

/// The open Modal. At most one picker is open, and a Modal has no draft to put back.
pub(super) enum Modal {
    /// Help, Models, Modes or Themes: a list to choose from.
    Catalog(PickerState),
    /// The children, with the rows as last built and the inputs they were built from, so a
    /// refresh rebuilds them only when the children or the hidden set moved.
    Agents {
        state: PickerState,
        rows: Vec<PickerItem>,
        inputs: AgentInputs,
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
}

impl Picker {
    /// Opens the Modal `kind`, replacing any picker open. Nothing opens for Agents with no
    /// children (an empty list) and for Providers with no list.
    pub(super) fn open_modal(&mut self, kind: PickerKind) {
        let modal = match kind {
            PickerKind::Help => Modal::Catalog(PickerState::new(kind, Vec::new())),
            PickerKind::Agents => {
                let inputs = self.agent_inputs();
                let rows = self.agent_rows();
                if rows.is_empty() {
                    return;
                }
                Modal::Agents {
                    state: PickerState::new(kind, rows.clone()),
                    rows,
                    inputs,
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
        if let Some(picker_key) = picker_key(key) {
            self.apply(picker_key);
            return;
        }
        match EditAction::typed(key) {
            Some(EditAction::Delete) => self.modal_backspace(),
            Some(EditAction::Type(ch)) => self.modal_append(ch),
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
            // The filter works at the input limit: the Composer no longer pre-filters it.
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
        let startup_provider = ProviderKind::parse(&self.startup.provider_profile).ok();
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
                write_turn(&self.agent, &self.ui, TurnSummary::Error(message));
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
        let latest = self.agent_inputs();
        if matches!(&self.open, Some(Open::Modal(Modal::Agents { inputs, .. })) if inputs.same(&latest))
        {
            return;
        }
        let built = self.agent_rows();
        if let Some(Open::Modal(Modal::Agents {
            state,
            rows,
            inputs,
        })) = self.open.as_mut()
        {
            *inputs = latest;
            if *rows != built {
                state.replace_items(built.clone());
                *rows = built;
            }
        }
    }

    fn agent_inputs(&self) -> AgentInputs {
        AgentInputs {
            children: children_slice(self.agent.borrow().state()),
            hidden: self.ui.borrow().select(hidden_children),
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

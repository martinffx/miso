//! The Modal pickers: Help, Agents, Models, Modes, Themes and Providers. A Modal takes the keys
//! from the derived Screen and hides the Composer, so it reads its own keys and never touches
//! the draft. What a choice does it does itself, through the stores: the Agent Store sends the
//! model, mode and theme picks (as `SetSetting`, which saves the Saved Default, when the config is
//! loaded and the key is not env-locked; as the session-only `SetModel` and `SetMode` otherwise),
//! and the UI Store holds the theme and the inspected child.
//!
//! `/provider` is a chain: choose a provider, then one of its models. Escape drops the whole
//! chain.

use super::{Open, Picker, picker_key};
use crate::agent::protocol::ProviderStatus;
use crate::auth::Readiness;
use crate::config::{ModelId, ProviderId, Setting, SettingKey};
use crate::ui::realm::agents::picker_items;
use crate::ui::realm::components::text_editor::EditAction;
use crate::ui::realm::slash::catalog::picker_model_name;
use crate::ui::realm::slash::{
    PickerItem, PickerState, mode_catalog, model_picker_items, theme_catalog,
};
use crate::ui::store::agent::{ChildrenSlice, children_slice, mode, model_name};
use crate::ui::store::turn::{TurnSummary, write_turn};
use crate::ui::store::ui::{
    ActiveTheme, PickerKind, UiAction, model_names, picker_providers, provider_table,
};
use std::sync::Arc;
use tuirealm::event::KeyEvent;

/// The open Modal. At most one picker is open, and a Modal has no draft to put back.
pub(super) enum Modal {
    /// Help, Models, Modes or Themes: a list to choose from.
    Catalog(PickerState),
    /// The children, with the rows as last built and the children slice they were built from,
    /// compared by pointer, so a refresh rebuilds them only when the children moved.
    Agents {
        state: PickerState,
        rows: Vec<PickerItem>,
        children: Arc<ChildrenSlice>,
    },
    /// The first step of `/provider`: the providers to choose from.
    Providers {
        state: PickerState,
        entries: Arc<Vec<ProviderStatus>>,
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
                let children = children_slice(self.agent.borrow().state());
                let rows = self.agent_rows();
                if rows.is_empty() {
                    return;
                }
                Modal::Agents {
                    state: PickerState::new(kind, rows.clone()),
                    rows,
                    children,
                }
            }
            PickerKind::Models => {
                let provider = self
                    .current_provider()
                    .map_or(self.startup.provider_profile.clone(), |provider| {
                        provider.as_str().to_string()
                    });
                let (provider_table, model_names) = {
                    let ui = self.ui.borrow();
                    (ui.select(provider_table), ui.select(model_names))
                };
                let items = model_picker_items(
                    &provider,
                    &provider_table,
                    &model_names,
                    &self.picker_model_name(),
                );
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

    /// A character for the Modal: Help closes on `q` or `?` and has nothing to filter; the rest
    /// filter, Space included.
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
                let mut agent = self.agent.borrow_mut();
                let sent = if agent.saves_default(SettingKey::Mode) {
                    agent.set_setting(Setting::Mode(item.value))
                } else {
                    agent.set_mode(item.value)
                };
                drop(agent);
                if sent {
                    self.close();
                }
            }
            (PickerKind::Themes, Some(item)) => {
                let active = ActiveTheme::named(&item.value);
                self.ui
                    .borrow_mut()
                    .dispatch(UiAction::Theme(Box::new(active)));
                let mut agent = self.agent.borrow_mut();
                if agent.saves_default(SettingKey::Theme) {
                    agent.set_setting(Setting::Theme(item.value));
                }
                drop(agent);
                self.close();
            }
            (PickerKind::Providers, Some(item)) => self.select_provider(&item.value),
            _ => {}
        }
    }

    /// Sends the model pick (see `AgentStore::set_model`) and closes. A same-provider pick shows at once; a cross-provider one
    /// waits for the Agent's Session, so the Status Bar never names a model the Agent has not
    /// switched to.
    fn set_model(&mut self, model: ModelId) {
        let startup_provider = ProviderId::from_spelling(&self.startup.provider_profile).ok();
        if self.agent.borrow_mut().set_model(model, startup_provider) {
            self.close();
        }
    }

    /// Enter on provider `value` in the chain: a provider with a credential moves on to its
    /// models, one without ends the chain and says why. A provider that is only a guess never ends it.
    fn select_provider(&mut self, value: &str) {
        let Some(Open::Modal(Modal::Providers { entries, .. })) = &self.open else {
            return;
        };
        let Some(entry) = entries.iter().find(|entry| entry.kind.as_str() == value) else {
            return;
        };
        let provider = entry.kind.clone();
        let current = self
            .current_provider()
            .is_some_and(|current| current == provider);
        match entry.status.readiness(provider.as_str()) {
            Readiness::Blocked(hint) => {
                let message = format!("{provider} has no credential: {hint}");
                self.close();
                write_turn(&self.agent, &self.ui, TurnSummary::Error(message));
            }
            Readiness::Ready | Readiness::Unchecked(_) => {
                // Another provider's current model is not in this catalog.
                let current = if current {
                    self.picker_model_name()
                } else {
                    String::new()
                };
                let (provider_table, model_names) = {
                    let ui = self.ui.borrow();
                    (ui.select(provider_table), ui.select(model_names))
                };
                let items =
                    model_picker_items(provider.as_str(), &provider_table, &model_names, &current);
                self.open = Some(Open::Modal(Modal::ProviderModels(PickerState::new(
                    PickerKind::Models,
                    items,
                ))));
            }
        }
    }

    /// Replaces the Agents rows when the children changed them.
    pub(super) fn refresh_agents(&mut self) {
        if !matches!(&self.open, Some(Open::Modal(Modal::Agents { .. }))) {
            return;
        }
        let latest = children_slice(self.agent.borrow().state());
        if matches!(&self.open, Some(Open::Modal(Modal::Agents { children, .. })) if Arc::ptr_eq(children, &latest))
        {
            return;
        }
        let built = self.agent_rows();
        if let Some(Open::Modal(Modal::Agents {
            state,
            rows,
            children,
        })) = self.open.as_mut()
        {
            *children = latest;
            if *rows != built {
                state.replace_items(built.clone());
                *rows = built;
            }
        }
    }

    /// The `/agents` rows: the Agent Store's children.
    fn agent_rows(&self) -> Vec<PickerItem> {
        picker_items(self.agent.borrow().state())
    }

    /// The provider of the Session's model; the startup profile's before the first Session.
    fn current_provider(&self) -> Option<ProviderId> {
        match self.agent.borrow().root() {
            Some(session) => Some(session.settings().model.provider()),
            None => ProviderId::from_spelling(&self.startup.provider_profile).ok(),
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

fn provider_rows(entries: &[ProviderStatus]) -> Vec<PickerItem> {
    entries
        .iter()
        .map(|entry| {
            let description = match entry.status.readiness(entry.kind.as_str()) {
                Readiness::Ready => "Credential available".to_string(),
                Readiness::Blocked(hint) => format!("No credential: {hint}"),
                Readiness::Unchecked(note) => note.to_string(),
            };
            PickerItem::new(entry.kind.as_str(), entry.kind.as_str(), description)
                .current(entry.current)
        })
        .collect()
}

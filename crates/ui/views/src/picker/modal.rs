//! The Modal pickers: Help, Agents, Models, Modes, Themes and Providers. A Modal takes the keys
//! from the derived Screen and hides the Composer, so it reads its own keys and never touches
//! the draft. What a choice does it does itself, through the stores: the Agent Store sends the
//! model, mode and theme picks (as `SetSetting`, which saves the Saved Default, when the config is
//! loaded and the key is not env-locked; as the session-only `SetModel` and `SetMode` otherwise),
//! and the UI Store holds the theme and the inspected child.

use super::{Open, Picker, picker_key};
use crate::agents::picker_items;
use crate::slash::{PickerItem, PickerState, mode_catalog, model_picker_items, theme_catalog};
use crate::text_editor::EditAction;
use miso_core::config::ThemeName;
use miso_core::config::{ModelId, ProviderId, Setting, SettingKey};
use miso_core::recent_models::RecentModels;
use miso_ui_store::agent::{ChildrenSlice, children_slice, mode, pending_model};
use miso_ui_store::ui::{PickerKind, UiAction, model_names, picker_providers, provider_table};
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
}

impl Modal {
    pub(super) fn state(&self) -> &PickerState {
        match self {
            Self::Catalog(state) | Self::Agents { state, .. } => state,
        }
    }

    fn state_mut(&mut self) -> &mut PickerState {
        match self {
            Self::Catalog(state) | Self::Agents { state, .. } => state,
        }
    }

    /// The kind the UI Store's request names.
    pub(super) fn requested(&self) -> PickerKind {
        self.state().kind()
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
    /// children (an empty list) and for Models with no provider to name the model in force.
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
                let Some(current) = self.current_model() else {
                    return;
                };
                let (statuses, provider_table, model_names) = {
                    let ui = self.ui.borrow();
                    (
                        ui.select(picker_providers).unwrap_or_default(),
                        ui.select(provider_table),
                        ui.select(model_names),
                    )
                };
                // Read at each open: every Miso process records its picks in the same place.
                let recents = self
                    .startup
                    .recent_models
                    .as_ref()
                    .map(RecentModels::list)
                    .unwrap_or_default();
                let capabilities = self
                    .agent
                    .borrow()
                    .select(|s| s.live().runtime_capabilities().cloned())
                    .flatten();
                let items = model_picker_items(
                    capabilities.as_deref(),
                    &statuses,
                    &provider_table,
                    &model_names,
                    &current,
                    &recents,
                );
                Modal::Catalog(PickerState::new(kind, items))
            }
            PickerKind::Modes => {
                let current = mode(&self.agent.borrow(), &self.startup.current_mode);
                let items = mode_catalog(&self.startup.modes, &current);
                Modal::Catalog(PickerState::new(kind, items))
            }
            PickerKind::Themes => {
                let name = self.ui.borrow().select(|ui| ui.theme.as_str());
                Modal::Catalog(PickerState::new(kind, theme_catalog(name)))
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
                let active = ThemeName::parse(&item.value);
                self.ui.borrow_mut().dispatch(UiAction::Theme(active));
                let mut agent = self.agent.borrow_mut();
                if agent.saves_default(SettingKey::Theme) {
                    agent.set_setting(Setting::Theme(item.value));
                }
                drop(agent);
                self.close();
            }
            _ => {}
        }
    }

    /// Sends the model pick (see `AgentStore::set_model`), records it and closes. A
    /// same-provider pick shows at once; a cross-provider one waits for the Agent's Session, so
    /// the Status Bar never names a model the Agent has not switched to.
    fn set_model(&mut self, model: ModelId) {
        let startup_provider = ProviderId::from_spelling(&self.startup.provider_profile).ok();
        let sent = self
            .agent
            .borrow_mut()
            .set_model(model.clone(), startup_provider);
        if sent {
            if let Some(recent) = &self.startup.recent_models {
                recent.record(&model);
            }
            self.close();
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

    /// The model in force: a pick not yet carried by the Session, else the Session's, else the
    /// startup profile's.
    fn current_model(&self) -> Option<ModelId> {
        let agent = self.agent.borrow();
        if let Some(model) = pending_model(agent.state()) {
            return Some(model.clone());
        }
        match agent.root() {
            Some(session) => Some(session.settings().model.clone()),
            None => ProviderId::from_spelling(&self.startup.provider_profile)
                .ok()
                .map(|provider| ModelId::from_legacy(provider, &self.startup.current_model)),
        }
    }
}

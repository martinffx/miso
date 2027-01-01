//! The UI Store's picker slice: which picker is asked for, the keys the Composer forwards to it
//! and the selectors over them.

use super::UiState;
use miso_core::protocol::ProviderStatus;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Agents,
    Commands,
    Help,
    Files,
    Models,
    Modes,
    Themes,
}

impl PickerKind {
    /// Whether the picker takes the keys and hides the Composer. The Command and File Reference
    /// pickers leave both with the Composer.
    pub fn is_modal(self) -> bool {
        !matches!(self, Self::Commands | Self::Files)
    }
}

/// A key the Composer forwards to the picker open beside it; the Composer keeps the rest of the
/// keys for editing the draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKey {
    Next,
    Previous,
    Select,
    Close,
    /// Complete the query, or show the next match.
    Complete,
}

/// A picker asked for. The Model Picker carries the Agent's providers it lists models from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRequest {
    Commands,
    Files,
    Help,
    Agents,
    Models(Arc<Vec<ProviderStatus>>),
    Modes,
    Themes,
}

impl PickerRequest {
    pub(crate) fn kind(&self) -> PickerKind {
        match self {
            Self::Commands => PickerKind::Commands,
            Self::Files => PickerKind::Files,
            Self::Help => PickerKind::Help,
            Self::Agents => PickerKind::Agents,
            Self::Models(_) => PickerKind::Models,
            Self::Modes => PickerKind::Modes,
            Self::Themes => PickerKind::Themes,
        }
    }
}

/// A request for `kind` in a test; the Model Picker has no providers to list.
#[cfg(any(test, feature = "test-support"))]
impl From<PickerKind> for PickerRequest {
    fn from(kind: PickerKind) -> Self {
        match kind {
            PickerKind::Commands => Self::Commands,
            PickerKind::Files => Self::Files,
            PickerKind::Help => Self::Help,
            PickerKind::Agents => Self::Agents,
            PickerKind::Models => Self::Models(Arc::default()),
            PickerKind::Modes => Self::Modes,
            PickerKind::Themes => Self::Themes,
        }
    }
}

/// What was asked of the pickers: the latest open request and the keys forwarded since the Picker
/// last looked. The Picker compares `opens` with the count it last acted on, and drains `keys`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PickerRequests {
    /// The picker asked for and not yet closed.
    pub open: Option<PickerRequest>,
    /// How many times a picker was asked for; a request for the picker already open restarts it.
    pub opens: u64,
    /// Forwarded keys not yet handled, oldest first.
    pub keys: Vec<PickerKey>,
}

/// Selector: the kind of the picker asked for and not yet closed.
pub fn picker_open(state: &UiState) -> Option<PickerKind> {
    state.picker.open.as_ref().map(PickerRequest::kind)
}

/// Selector: whether a Modal picker is asked for and not yet closed. A Modal takes the keys from
/// the Composer and hides it.
pub fn modal_picker_open(state: &UiState) -> bool {
    state
        .picker
        .open
        .as_ref()
        .is_some_and(|request| request.kind().is_modal())
}

/// Selector: how many times a picker was asked for.
pub fn picker_opens(state: &UiState) -> u64 {
    state.picker.opens
}

/// Selector: the keys forwarded to the open Composer Picker and not yet handled, oldest first.
pub fn picker_keys(state: &UiState) -> Vec<PickerKey> {
    state.picker.keys.clone()
}

/// Selector: the providers the Model Picker lists models from.
pub fn picker_providers(state: &UiState) -> Option<Arc<Vec<ProviderStatus>>> {
    match &state.picker.open {
        Some(PickerRequest::Models(entries)) => Some(entries.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{UiAction, UiStore};

    #[test]
    fn a_picker_request_opens_it_and_every_request_is_counted() {
        let mut store = UiStore::default();
        assert_eq!(store.select(picker_open), None);

        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        assert_eq!(store.select(picker_open), Some(PickerKind::Commands));
        assert_eq!(store.select(picker_opens), 1);

        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        assert_eq!(
            store.select(picker_opens),
            2,
            "asking again restarts the picker"
        );

        store.dispatch(UiAction::ClosePicker);
        assert_eq!(store.select(picker_open), None);
        assert_eq!(store.select(picker_opens), 2);
    }

    #[test]
    fn only_the_modal_kinds_are_modal_and_the_providers_ride_with_their_request() {
        let mut store = UiStore::default();
        assert!(!store.select(modal_picker_open));
        for (request, modal) in [
            (PickerRequest::Commands, false),
            (PickerRequest::Files, false),
            (PickerRequest::Help, true),
            (PickerRequest::Agents, true),
            (PickerRequest::Modes, true),
            (PickerRequest::Themes, true),
        ] {
            store.dispatch(UiAction::OpenPicker(request.clone()));
            assert_eq!(store.select(modal_picker_open), modal, "{request:?}");
            assert_eq!(store.select(picker_providers), None);
        }

        let providers = Arc::new(Vec::new());
        store.dispatch(UiAction::OpenPicker(PickerRequest::Models(
            providers.clone(),
        )));
        assert!(store.select(modal_picker_open));
        assert_eq!(store.select(picker_open), Some(PickerKind::Models));
        assert_eq!(store.select(picker_providers), Some(providers));
        assert_eq!(store.select(picker_opens), 7);

        store.dispatch(UiAction::ClosePicker);
        assert_eq!(store.select(picker_providers), None);
        assert!(!store.select(modal_picker_open));
    }

    #[test]
    fn forwarded_keys_queue_in_order_until_handled_and_none_queue_without_a_picker() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::PickerKey(PickerKey::Next));
        assert!(store.select(picker_keys).is_empty());

        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        for key in [PickerKey::Next, PickerKey::Previous, PickerKey::Select] {
            store.dispatch(UiAction::PickerKey(key));
        }
        assert_eq!(
            store.select(picker_keys),
            [PickerKey::Next, PickerKey::Previous, PickerKey::Select]
        );

        store.dispatch(UiAction::PickerKeysHandled(2));
        assert_eq!(store.select(picker_keys), [PickerKey::Select]);
        store.dispatch(UiAction::PickerKeysHandled(5));
        assert!(store.select(picker_keys).is_empty());
    }

    #[test]
    fn opening_or_closing_a_picker_drops_the_keys_forwarded_to_the_last_one() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        store.dispatch(UiAction::PickerKey(PickerKey::Close));
        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        assert!(store.select(picker_keys).is_empty());

        store.dispatch(UiAction::PickerKey(PickerKey::Close));
        store.dispatch(UiAction::ClosePicker);
        assert!(store.select(picker_keys).is_empty());
    }
}

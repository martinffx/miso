//! The UI Store's picker slice: which picker is asked for, the keys the Composer forwards to it
//! and the selectors over them.

use super::UiState;
use crate::agent::protocol::{ProviderEntry, UiPicker};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Agents,
    Commands,
    Help,
    Files,
    Models,
    Modes,
    Providers,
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
pub(crate) enum PickerKey {
    Next,
    Previous,
    Select,
    Close,
}

/// A picker asked for. The Providers picker carries the Agent's providers it lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PickerRequest {
    Commands,
    Files,
    Help,
    Agents,
    Models,
    Modes,
    Themes,
    Providers(Arc<Vec<ProviderEntry>>),
}

impl PickerRequest {
    pub(crate) fn kind(&self) -> PickerKind {
        match self {
            Self::Commands => PickerKind::Commands,
            Self::Files => PickerKind::Files,
            Self::Help => PickerKind::Help,
            Self::Agents => PickerKind::Agents,
            Self::Models => PickerKind::Models,
            Self::Modes => PickerKind::Modes,
            Self::Themes => PickerKind::Themes,
            Self::Providers(_) => PickerKind::Providers,
        }
    }
}

impl From<UiPicker> for PickerRequest {
    fn from(picker: UiPicker) -> Self {
        match picker {
            UiPicker::Commands => Self::Commands,
            UiPicker::Help => Self::Help,
            UiPicker::Models => Self::Models,
            UiPicker::Providers(entries) => Self::Providers(Arc::new(entries)),
            UiPicker::Themes => Self::Themes,
            UiPicker::Modes => Self::Modes,
            UiPicker::Agents => Self::Agents,
        }
    }
}

/// A request for `kind` in a test; the Providers kind has no list to ask with.
#[cfg(test)]
impl TryFrom<PickerKind> for PickerRequest {
    type Error = PickerKind;

    fn try_from(kind: PickerKind) -> Result<Self, PickerKind> {
        match kind {
            PickerKind::Commands => Ok(Self::Commands),
            PickerKind::Files => Ok(Self::Files),
            PickerKind::Help => Ok(Self::Help),
            PickerKind::Agents => Ok(Self::Agents),
            PickerKind::Models => Ok(Self::Models),
            PickerKind::Modes => Ok(Self::Modes),
            PickerKind::Themes => Ok(Self::Themes),
            PickerKind::Providers => Err(kind),
        }
    }
}

/// What was asked of the pickers: the latest open request and the keys forwarded since the Picker
/// last looked. The Picker compares `opens` with the count it last acted on, and drains `keys`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PickerRequests {
    /// The picker asked for and not yet closed.
    pub open: Option<PickerRequest>,
    /// How many times a picker was asked for; a request for the picker already open restarts it.
    pub opens: u64,
    /// Forwarded keys not yet handled, oldest first.
    pub keys: Vec<PickerKey>,
}

/// Selector: the kind of the picker asked for and not yet closed.
pub(crate) fn picker_open(state: &UiState) -> Option<PickerKind> {
    state.picker.open.as_ref().map(PickerRequest::kind)
}

/// Selector: whether a Modal picker is asked for and not yet closed. A Modal takes the keys from
/// the Composer and hides it.
pub(crate) fn modal_picker_open(state: &UiState) -> bool {
    state
        .picker
        .open
        .as_ref()
        .is_some_and(|request| request.kind().is_modal())
}

/// Selector: how many times a picker was asked for.
pub(crate) fn picker_opens(state: &UiState) -> u64 {
    state.picker.opens
}

/// Selector: the keys forwarded to the open Composer Picker and not yet handled, oldest first.
pub(crate) fn picker_keys(state: &UiState) -> Vec<PickerKey> {
    state.picker.keys.clone()
}

/// Selector: the providers the Providers picker lists.
pub(crate) fn picker_providers(state: &UiState) -> Option<Arc<Vec<ProviderEntry>>> {
    match &state.picker.open {
        Some(PickerRequest::Providers(entries)) => Some(entries.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::store::ui::{UiAction, UiStore};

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
            (PickerRequest::Models, true),
            (PickerRequest::Modes, true),
            (PickerRequest::Themes, true),
        ] {
            store.dispatch(UiAction::OpenPicker(request.clone()));
            assert_eq!(store.select(modal_picker_open), modal, "{request:?}");
            assert_eq!(store.select(picker_providers), None);
        }

        let providers = Arc::new(Vec::new());
        store.dispatch(UiAction::OpenPicker(PickerRequest::Providers(
            providers.clone(),
        )));
        assert!(store.select(modal_picker_open));
        assert_eq!(store.select(picker_open), Some(PickerKind::Providers));
        assert_eq!(store.select(picker_providers), Some(providers));
        assert_eq!(store.select(picker_opens), 8);

        store.dispatch(UiAction::OpenPicker(PickerRequest::Models));
        assert_eq!(store.select(picker_providers), None);
        store.dispatch(UiAction::OpenPicker(PickerRequest::Providers(Arc::new(
            Vec::new(),
        ))));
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

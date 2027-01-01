//! What a reload of a Session loses and a Client asks for again. A reloaded root opens in the
//! configured Mode unless it has work to continue, and one with no turns logs no Model. What the
//! Client showed is asked for again only over what the reload gave: a Mode logged or picked since
//! was set on purpose.

use miso_core::config::{ModelId, Setting};
use miso_core::protocol::Action;
use miso_core::session_log::stored_model;
use miso_core::types::Session;
use serde::{Deserialize, Serialize};

/// The Mode a Client showed, and the Model of a Session with no turns, while they are still to be
/// restored. A relaunch hands them to the Miso that takes over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShownSettings {
    pub mode: Option<ShownMode>,
    pub model: Option<ModelId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownMode {
    pub id: String,
    /// The Mode the Session had logged, which another one since was set on purpose.
    #[serde(default)]
    pub logged: Option<String>,
}

impl ShownSettings {
    /// What is still to be restored, and for the rest what `root` shows. One that already waits
    /// stands, so that a second drop does not take what a reload gave for what was shown.
    pub fn or_of(mut self, root: &Session) -> Self {
        let mode = root.live().mode();
        if self.mode.is_none() && !mode.is_empty() {
            self.mode = Some(ShownMode {
                id: mode.to_owned(),
                logged: root.logged_mode().map(str::to_owned),
            });
        }
        // A root with no configuration yet has not opened, so its Model was never shown.
        let opened = root.live().config().is_some();
        // Picking a Model of another runtime opens another Session, so none is asked for there.
        let native = root.runtime().is_native();
        if self.model.is_none() && opened && native && root.is_root_without_turns() {
            self.model = stored_model(root).cloned();
        }
        self
    }

    /// For a Session opened in place of the one these were shown on, which has logged no Mode.
    pub fn for_new_session(mut self) -> Self {
        if let Some(mode) = &mut self.mode {
            mode.logged = None;
        }
        self
    }

    /// Forgets what `root` shows again.
    pub fn shown_by(&mut self, root: &Session) {
        self.mode.take_if(|mode| mode.id == root.live().mode());
        self.model
            .take_if(|model| stored_model(root) == Some(model));
    }

    /// The user asks for `action`, which replaces what was to be restored.
    pub fn overridden_by(&mut self, action: &Action) {
        match action {
            Action::SetMode(_) | Action::SetSetting(Setting::Mode(_)) => self.mode = None,
            Action::SetModel(_) | Action::SetSetting(Setting::Model(_)) => self.model = None,
            _ => {}
        }
    }

    /// What asks for the Mode again on `root`; one the reload did not lose is forgotten.
    /// `open_subagent`: as for `goes_on_in`.
    pub fn ask_mode(&mut self, root: &Session, open_subagent: bool) -> Option<Action> {
        self.mode.take_if(|mode| {
            !reload_lost_mode(root, &mode.id, mode.logged.as_deref(), open_subagent)
        });
        let mode = self.mode.as_ref()?;
        Some(Action::SetMode(mode.id.clone()))
    }

    /// `ask_mode`, for the Model.
    pub fn ask_model(&mut self, root: &Session) -> Option<Action> {
        self.model.take_if(|model| !reload_lost_model(root, model));
        self.model.clone().map(Action::SetModel)
    }
}

/// Whether `root` goes on in the Mode `shown` with nothing asked. The loop that continues cut-off
/// work has not said so yet when it shows the root: it runs in the Mode logged. `open_subagent`:
/// whether a Subagent's Assignment is open, which is work to continue too.
pub fn goes_on_in(root: &Session, shown: &str, open_subagent: bool) -> bool {
    let given = root.live().mode();
    given == shown
        || (given.is_empty()
            && root.has_work_to_continue(open_subagent)
            && root.logged_mode() == Some(shown))
}

/// Whether the Mode a Client showed, `shown`, with `logged` the one the Session had logged then,
/// is to be asked for again on `root`.
fn reload_lost_mode(
    root: &Session,
    shown: &str,
    logged: Option<&str>,
    open_subagent: bool,
) -> bool {
    let given = root.live().mode();
    // A root whose loop has not yet said its Mode is about to open in the configured one.
    let reloaded = given.is_empty()
        || root
            .live()
            .config()
            .is_none_or(|config| given == config.saved.mode);
    given != shown
        && reloaded
        && root.logged_mode() == logged
        && !root.has_work_to_continue(open_subagent)
}

/// Whether the Model a Client showed for a Session with no turns is to be asked for again. Only
/// over the configured one, which is what a reload gives.
fn reload_lost_model(root: &Session, shown: &ModelId) -> bool {
    let given = stored_model(root);
    given != Some(shown)
        && root.runtime().is_native()
        && root.is_root_without_turns()
        && root
            .live()
            .config()
            .is_none_or(|config| given.is_some_and(|given| *given == config.effective_model()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::config::ConfigState;
    use miso_core::types::event::SessionDraft;
    use miso_core::types::{CallSettings, LiveChange};
    use std::path::Path;
    use std::sync::Arc;

    /// A root with no turns on its configured Model, as a reload gives it.
    fn opened(external: bool) -> Session {
        let config = ConfigState::for_test(Default::default(), Path::new("/unused/miso.toml"));
        let model = config.effective_model();
        let provider = model.provider();
        let mut draft = SessionDraft::new(Session::new());
        draft.replace_settings(CallSettings::with_model(model));
        draft.emit(LiveChange::Config(Arc::new(config)));
        if external {
            let id = "external".to_owned().try_into().unwrap();
            draft
                .apply_decider(|root| root.bind_acp(provider, id))
                .unwrap();
        }
        draft.session().clone()
    }

    #[test]
    fn an_open_subagent_keeps_the_logged_mode_of_a_reloaded_root() {
        let mut draft = SessionDraft::new(Session::new());
        draft
            .apply_decider(|root| {
                root.create_pending_user_turn(miso_core::types::UserMessage::new("look"))
            })
            .unwrap();
        draft.apply_certain_decider(|root| root.record_mode("plan"));
        draft.apply_certain_decider(Session::select_ready_user_turns);
        let turn = draft.session().turns()[0].id();
        draft
            .apply_decider(|root| root.mark_user_turn_ready(turn))
            .unwrap();
        let ready = draft.apply_certain_decider(Session::select_ready_user_turns);
        draft
            .apply_decider(|root| root.mark_submitting_user_turns_done(&ready))
            .unwrap();
        let root = draft.session().clone();
        let shown = || ShownSettings {
            mode: Some(ShownMode {
                id: "code".into(),
                logged: Some("plan".into()),
            }),
            ..ShownSettings::default()
        };

        assert!(goes_on_in(&root, "plan", true));
        assert_eq!(shown().ask_mode(&root, true), None);
        assert!(!goes_on_in(&root, "plan", false));
        assert!(shown().ask_mode(&root, false).is_some());
    }

    #[test]
    fn an_acp_model_is_not_restored() {
        assert_eq!(ShownSettings::default().or_of(&opened(true)).model, None);
        assert!(
            ShownSettings::default()
                .or_of(&opened(false))
                .model
                .is_some()
        );
    }

    #[test]
    fn a_model_is_not_restored_onto_an_acp_session() {
        let shown = || ShownSettings {
            model: Some("openai/other".parse().unwrap()),
            ..ShownSettings::default()
        };
        assert_eq!(shown().ask_model(&opened(true)), None);
        assert!(shown().ask_model(&opened(false)).is_some());
    }
}

//! The Agent Store's submission slice: the submission awaiting the Agent's answer, and the Model
//! ID picked and sent but not yet in the Session.

use super::remote::SUBAGENT_GONE;
use super::{AgentState, AgentStore};
use crate::composer::DraftKind;
use miso_core::command::registry::{RecognizedSlash, recognize};
use miso_core::config::{ModelId, ProviderId, Setting, SettingKey};
use miso_core::prompt::PLAN_MODE_ID;
use miso_core::protocol::Action;
use uuid::Uuid;

/// A Composer submission sent to the Agent and not yet answered. One value
/// carries what the UI needs to keep the Composer locked and to react to the
/// matching result.
#[derive(Debug, Clone)]
pub struct AwaitingSubmission {
    pub id: uuid::Uuid,
    pub source: SubmissionSource,
}

/// Where a submission's text came from, which decides what acceptance clears.
#[derive(Debug, Clone)]
pub enum SubmissionSource {
    /// Composer Enter. The exact text sent is cleared on acceptance, but only
    /// while the Composer still holds it as a draft of the same kind. It was written for
    /// `agent`, `None` for main or a Subagent's Session id: that is whose draft acceptance
    /// clears, and where the text goes unless it is session-wide (a built-in or empty), which
    /// goes to main.
    Composer {
        draft: String,
        kind: DraftKind,
        agent: Option<Uuid>,
    },
    /// A built-in chosen in the Command Picker. The Composer holds the draft
    /// the user had before opening the picker, which acceptance leaves alone.
    Picker,
}

/// Whether `text` is a built-in, which acts on the whole Session whichever agent was viewed
/// when it was typed. Anything else is addressed to the agent it was written for.
fn is_session_wide(text: &str) -> bool {
    matches!(
        recognize(text),
        RecognizedSlash::Empty | RecognizedSlash::Command(_)
    )
}

/// Whether a submission is the user's own, which may wake a Daemon the user stopped, or an
/// automatic frame effect's, which never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waking {
    /// The user sent it: the one thing that wakes a stopped Daemon.
    User,
    /// A frame effect sent it: a stopped Daemon takes it, and nothing wakes one for it.
    Effect,
}

/// Selector: the submission awaiting the Agent's answer.
pub fn awaiting(state: &AgentState) -> Option<&AwaitingSubmission> {
    state.awaiting.as_ref()
}

/// Selector: the submission `id` is the one awaiting the Agent's answer.
pub fn is_awaiting(state: &AgentState, id: Uuid) -> bool {
    awaiting(state).is_some_and(|awaiting| awaiting.id == id)
}

/// Selector: the Model ID picked and sent, shown until the Session carries it.
pub fn pending_model(state: &AgentState) -> Option<&ModelId> {
    state.pending_model.as_ref()
}

impl AgentStore {
    /// Sends `text` to the Agent unchanged and records the submission as awaiting its answer. It
    /// goes to the Subagent it was written in, unless it is a built-in, which acts on the whole
    /// Session and goes to main. This is the user's own submission, so it wakes a Daemon the user
    /// stopped (`wake_for_submission`); nothing else does. None when the Agent is gone, or when the
    /// wake finds that a Subagent the draft was written for is no longer listed, or that the Mode
    /// or the Model is not the one shown: nothing is awaited, and the refusal says why.
    pub fn submit(&mut self, text: String, source: SubmissionSource) -> Option<Uuid> {
        let written_for = match &source {
            SubmissionSource::Composer { agent, .. } if !is_session_wide(&text) => *agent,
            _ => None,
        };
        let to = self.prepare_submission(written_for, Waking::User)?;
        self.submit_action(source, to, |submission_id| Action::SubmitComposer {
            submission_id,
            text,
        })
    }

    /// Sends `text` as an automatic frame effect does, such as the fresh Session a Trust answer
    /// starts. A frame effect never wakes a Daemon the user stopped: a stopped Daemon takes
    /// nothing from it, and the draft of the effect is not a user's to keep.
    pub fn submit_effect(&mut self, text: String, source: SubmissionSource) -> Option<Uuid> {
        let to = self.prepare_submission(None, Waking::Effect)?;
        self.submit_action(source, to, |submission_id| Action::SubmitComposer {
            submission_id,
            text,
        })
    }

    /// Switches this Session to Plan Mode, without saving it, then sends `task` to main as the
    /// user's message, whichever agent `source` was written for. The Daemon takes requests in the
    /// order sent, so the turn runs in Plan Mode. None, with nothing awaited, when the Agent is
    /// gone. A stopped Daemon is woken first, so the Mode switch reaches it too, and both
    /// requests go to the root the wake opened.
    pub fn submit_plan_task(&mut self, task: String, source: SubmissionSource) -> Option<Uuid> {
        let to = self.prepare_submission(None, Waking::User)?;
        let switches_mode = match to {
            Some(root) => self.dispatch_to(root, Action::SetMode(PLAN_MODE_ID.into())),
            None => self.set_mode(PLAN_MODE_ID.into()),
        };
        if !switches_mode {
            return None;
        }
        self.submit_action(source, to, |submission_id| Action::SubmitComposer {
            submission_id,
            text: task,
        })
    }

    /// Sends the Shell Draft `command` to the Agent to run as a User Shell Call, unchanged and
    /// with no local built-in or quit handling, and records the submission as awaiting its
    /// answer. It goes to `agent`: `None` for main, else a Subagent's Session id. None when the
    /// Agent is gone: nothing is awaited, and the link says so.
    pub fn submit_shell(&mut self, command: String, agent: Option<Uuid>) -> Option<Uuid> {
        let source = SubmissionSource::Composer {
            draft: command.clone(),
            kind: DraftKind::Shell,
            agent,
        };
        let to = self.prepare_submission(agent, Waking::User)?;
        self.submit_action(source, to, |submission_id| Action::SubmitShell {
            submission_id,
            command,
        })
    }

    /// Prepares a submission written for `agent`: wakes a stopped Daemon when the user asked for
    /// it (`waking`), and settles where the submission goes. Main resolves against the root the
    /// wake opened, and a Subagent's Session id is kept only while the woke root still lists it:
    /// a draft is never quietly redirected to main. Without a wake the destination is left as
    /// written, so the Daemon answers a draft written for a Subagent that is gone, as before.
    /// `None` when the submission cannot go out, with the draft kept and the refusal showing why.
    ///
    /// Returns the destination: `None` for main, whose root is the pinned one, unless the wake
    /// just replaced it — then the destination is the root the wake opened.
    fn prepare_submission(&mut self, agent: Option<Uuid>, waking: Waking) -> Option<Option<Uuid>> {
        let woken = match waking {
            Waking::User => {
                let woken = self.is_stopped();
                if let Err(reason) = self.wake_for_submission() {
                    self.refuse(&reason);
                    return None;
                }
                woken
            }
            Waking::Effect => {
                if self.is_stopped() {
                    return None;
                }
                false
            }
        };
        if woken && agent.is_some_and(|session| !self.knows_destination(Some(session))) {
            // The wake happened, and the submission it opened the Daemon for will not be written:
            // nothing of it is left behind.
            self.remote.settle_wake();
            self.refuse(SUBAGENT_GONE);
            return None;
        }
        Some(match (agent, woken) {
            // A wake replaced the root the frame pinned, and nothing pins mid-frame: main goes to
            // the root the wake opened.
            (None, true) => Some(self.main_destination()),
            (written_for, _) => written_for,
        })
    }

    fn submit_action(
        &mut self,
        source: SubmissionSource,
        to: Option<Uuid>,
        action: impl FnOnce(Uuid) -> Action,
    ) -> Option<Uuid> {
        let id = Uuid::new_v4();
        let sent = match to {
            Some(session) => self.dispatch_to(session, action(id)),
            None => self.dispatch(action(id)),
        };
        if !sent {
            // A submission refused before it went out leaves nothing of a wake behind either.
            self.remote.settle_wake();
            return None;
        }
        self.state.awaiting = Some(AwaitingSubmission { id, source });
        Some(id)
    }

    /// Ends the wait for the outcome of `id`; none, and the wait stands, for any other submission.
    pub fn settle(&mut self, id: Uuid) -> Option<AwaitingSubmission> {
        is_awaiting(&self.state, id)
            .then(|| self.state.awaiting.take())
            .flatten()
    }

    /// Ends the wait whatever the submission, as when the Agent is gone.
    pub fn abandon_awaiting(&mut self) -> Option<AwaitingSubmission> {
        self.state.awaiting.take()
    }

    /// Sends the Model pick and says whether it reached the Agent: `SetSetting` when the pick can
    /// be saved as the Saved Default, `SetModel` (this session only) when it cannot. A same-provider pick shows at
    /// once; a cross-provider one waits for the Agent's Session, so nothing names a model the
    /// Agent has not switched to.
    /// `startup_provider` stands for the provider in force until the first Session is pinned.
    pub fn set_model(&mut self, model_id: ModelId, startup_provider: Option<ProviderId>) -> bool {
        let (provider, is_current) = match self.root() {
            Some(root) => (
                Some(root.settings().model.provider()),
                root.settings().model == model_id,
            ),
            None => (startup_provider, false),
        };
        // A CLI can reject even a model on the current profile.
        let same_provider = provider == Some(model_id.provider())
            && self
                .root()
                .is_none_or(|s| matches!(s.runtime(), miso_core::types::SessionRuntime::Native));
        let action = if self.saves_default(SettingKey::Model) {
            Action::SetSetting(Setting::Model(model_id.clone()))
        } else {
            Action::SetModel(model_id.clone())
        };
        if !self.dispatch(action) {
            return false;
        }
        // Selecting the model in force publishes nothing, so no change would clear it, unless an
        // earlier pick is still in flight: that one publishes first, so keep showing this pick
        // until its own Session arrives.
        let in_flight = self.state.pending_model.is_some();
        self.state.pending_model =
            (same_provider && (in_flight || !is_current)).then_some(model_id);
        true
    }

    /// Drops the pending Model ID once the pinned root carries it. Level-triggered, so it also
    /// settles a switch to the model already in force, which changes no Session slice.
    pub fn settle_pending_model(&mut self) {
        let carried = self.root().map(|root| &root.settings().model);
        if self.state.pending_model.as_ref() == carried {
            self.state.pending_model = None;
        }
    }

    /// Drops the pending Model ID: the Agent reported an error, and a rejected switch leaves the
    /// old model in force.
    pub fn clear_pending_model(&mut self) {
        self.state.pending_model = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::remote::fake::FakeConnection;
    use crate::test_support::{ActionReceiver, LiveFixture, disconnect};
    use miso_core::protocol::AgentError;
    use miso_core::types::{Session, apply_model};

    fn store() -> (AgentStore, ActionReceiver, LiveFixture) {
        let fixture = LiveFixture::new();
        let rx = fixture.receiver();
        let mut store = fixture.store();
        store.pin_root();
        (store, rx, fixture)
    }

    fn model_other_than_current(fixture: &LiveFixture) -> ModelId {
        let current = fixture.live.session().settings().model.to_string();
        let other = if current == "openai/gpt-5.5" {
            "openai/gpt-6.1-sol"
        } else {
            "openai/gpt-5.5"
        };
        other.parse().unwrap()
    }

    #[test]
    fn submit_sends_the_command_and_records_the_wait() {
        let (mut store, mut rx, _fixture) = store();

        let id = store.submit("hi".into(), SubmissionSource::Picker).unwrap();

        assert_eq!(
            rx.try_recv().unwrap(),
            Action::SubmitComposer {
                submission_id: id,
                text: "hi".into()
            }
        );
        assert!(is_awaiting(store.state(), id));
        assert_eq!(awaiting(store.state()).map(|a| a.id), Some(id));
    }

    #[test]
    fn submit_shell_sends_the_command_and_waits_as_a_shell_draft() {
        let (mut store, mut rx, _fixture) = store();

        let id = store.submit_shell("ls -la".into(), None).unwrap();

        assert_eq!(
            rx.try_recv().unwrap(),
            Action::SubmitShell {
                submission_id: id,
                command: "ls -la".into()
            }
        );
        let waiting = awaiting(store.state()).unwrap();
        assert_eq!(waiting.id, id);
        assert!(matches!(
            &waiting.source,
            SubmissionSource::Composer { draft, kind: DraftKind::Shell, .. } if draft == "ls -la"
        ));
    }

    #[test]
    fn submit_shell_to_a_gone_agent_awaits_nothing() {
        let (mut store, _rx, fixture) = store();
        disconnect(&fixture.wire, &mut store);

        assert!(store.submit_shell("ls".into(), None).is_none());
        assert!(awaiting(store.state()).is_none());
    }

    #[test]
    fn submit_to_a_gone_agent_awaits_nothing() {
        let (mut store, _rx, fixture) = store();
        disconnect(&fixture.wire, &mut store);

        assert!(
            store
                .submit("hi".into(), SubmissionSource::Picker)
                .is_none()
        );
        assert!(awaiting(store.state()).is_none());
    }

    #[test]
    fn a_settled_submission_clears_the_wait_only_for_its_id() {
        let (mut store, _rx, _fixture) = store();
        let id = store.submit("hi".into(), SubmissionSource::Picker).unwrap();

        assert!(store.settle(Uuid::new_v4()).is_none());
        assert!(is_awaiting(store.state(), id));
        assert_eq!(store.settle(id).map(|a| a.id), Some(id));
        assert!(awaiting(store.state()).is_none());
        assert!(store.settle(id).is_none());
    }

    #[test]
    fn abandoning_ends_the_wait_whatever_it_is() {
        let (mut store, _rx, _fixture) = store();
        store.submit("hi".into(), SubmissionSource::Picker);

        assert!(store.abandon_awaiting().is_some());
        assert!(awaiting(store.state()).is_none());
        assert!(store.abandon_awaiting().is_none());
    }

    #[test]
    fn the_pending_model_clears_when_the_session_carries_it() {
        let (mut store, mut rx, mut fixture) = store();
        let other = model_other_than_current(&fixture);

        assert!(store.set_model(other.clone(), None));
        assert_eq!(rx.try_recv().unwrap(), Action::SetModel(other.clone()));
        assert_eq!(pending_model(store.state()), Some(&other));

        store.settle_pending_model();
        assert_eq!(pending_model(store.state()), Some(&other));

        let mut next = fixture.live.session().clone();
        apply_model(&mut next, other.clone());
        fixture.publish(&next);
        store.drain_inbound();
        store.pin_root();
        store.settle_pending_model();
        assert_eq!(pending_model(store.state()), None);
    }

    #[test]
    fn a_model_pick_under_a_loaded_config_is_saved_and_stays_pending_as_before() {
        let mut fixture = LiveFixture::new();
        let config = miso_core::config::ConfigState::for_test_on(
            miso_core::config::Config::on_openai().model,
            Default::default(),
            std::path::Path::new("/cfg/miso.toml"),
        );
        fixture
            .live
            .change(|draft| draft.live_mut().set_config(std::sync::Arc::new(config)));
        let mut rx = fixture.receiver();
        let mut store = fixture.store();
        store.pin_root();
        let other = model_other_than_current(&fixture);

        assert!(store.set_model(other.clone(), None));

        assert_eq!(
            rx.try_recv().unwrap(),
            Action::SetSetting(Setting::Model(other.clone()))
        );
        assert_eq!(pending_model(store.state()), Some(&other));
    }

    #[test]
    fn picking_the_model_in_force_stays_unpending_until_an_earlier_pick_is_in_flight() {
        let (mut store, _rx, fixture) = store();
        let current = fixture.live.session().settings().model.clone();
        let other = model_other_than_current(&fixture);

        store.set_model(current.clone(), None);
        assert_eq!(pending_model(store.state()), None);

        store.set_model(other, None);
        store.set_model(current.clone(), None);
        assert_eq!(pending_model(store.state()), Some(&current));
        store.settle_pending_model();
        assert_eq!(pending_model(store.state()), None);
    }

    #[test]
    fn a_pending_model_survives_the_reconcile_and_is_dropped_by_a_handled_error() {
        let (mut store, _rx, mut fixture) = store();
        let other = model_other_than_current(&fixture);
        let mut errored = fixture.live.session().clone();
        errored
            .live_mut()
            .set_error(AgentError::Other("boom".into()));
        fixture.publish(&errored);
        store.drain_inbound();
        store.pin_root();

        store.set_model(other.clone(), None);
        store.settle_pending_model();
        assert_eq!(pending_model(store.state()), Some(&other));

        store.clear_pending_model();
        assert_eq!(pending_model(store.state()), None);
    }

    #[test]
    fn the_attached_sessions_provider_decides_whether_a_pick_shows_not_the_startup_one() {
        // A Client always attaches to a Session, so the startup provider is never consulted.
        let wire = FakeConnection::default();
        let mut store = crate::test_support::detached_over(&wire);
        let current = Session::default().settings().model.clone();
        assert_eq!(current.provider().as_str(), "openrouter");
        let same_provider: ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
        let other_provider: ModelId = "openai/gpt-5.5".parse().unwrap();

        store.set_model(other_provider, Some(ProviderId::new("openai").unwrap()));
        assert_eq!(pending_model(store.state()), None);
        store.set_model(
            same_provider.clone(),
            Some(ProviderId::new("openai").unwrap()),
        );
        assert_eq!(pending_model(store.state()), Some(&same_provider));
    }

    #[test]
    fn a_model_that_cannot_be_sent_is_not_pending() {
        let (mut store, _rx, fixture) = store();
        disconnect(&fixture.wire, &mut store);

        assert!(!store.set_model(model_other_than_current(&fixture), None));
        assert_eq!(pending_model(store.state()), None);
    }
    #[test]
    fn a_cross_provider_pick_is_sent_but_not_shown_until_the_session_carries_it() {
        let (mut store, mut rx, fixture) = store();
        let current = fixture.live.session().settings().model.provider();
        let other: ModelId = if current.as_str() == "openai" {
            "openrouter/moonshotai/kimi-k3"
        } else {
            "openai/gpt-5.5"
        }
        .parse()
        .unwrap();

        assert!(store.set_model(other.clone(), None));

        assert_eq!(rx.try_recv().unwrap(), Action::SetModel(other));
        assert_eq!(pending_model(store.state()), None);
    }
}

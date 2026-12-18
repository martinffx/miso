//! The config options: the model, the mode, Yolo Mode and Auto Approval, and the action an
//! editor's change of one becomes.

use agent_client_protocol::Error;
use agent_client_protocol::v1::schema::{
    ClientCapabilities, SessionConfigOption, SessionConfigOptionCategory, SessionConfigOptionValue,
    SessionConfigSelectGroup, SessionConfigSelectOption,
};

use crate::acp::error::invalid_params;
use crate::agent::live_session::stored_model;
use crate::agent::protocol::{Action, ProviderStatus};
use crate::agent::types::Session;
use crate::auth::CredentialStatus;
use crate::config::{CLAUDE_AGENT_PROVIDER, ModelId, ProviderId, models_for_provider};
use crate::prompt::ModeCatalogEntry;

const MODEL: &str = "model";
const MODE: &str = "mode";
const YOLO: &str = "yolo";
const AUTO_APPROVAL: &str = "auto_approval";

/// Whether the editor shows on/off options, as it said when it initialized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::acp) enum Toggles {
    Supported,
    #[default]
    Unsupported,
}

impl From<&ClientCapabilities> for Toggles {
    fn from(capabilities: &ClientCapabilities) -> Self {
        let boolean = capabilities
            .session
            .as_ref()
            .and_then(|session| session.config_options.as_ref())
            .and_then(|options| options.boolean.as_ref());
        if boolean.is_some() {
            Self::Supported
        } else {
            Self::Unsupported
        }
    }
}

/// What the editor can pick from, beside the Session's own values.
#[derive(Debug, Clone)]
pub(in crate::acp) struct Offer {
    pub(in crate::acp) modes: Vec<ModeCatalogEntry>,
    /// The Model a Session that stores none starts with.
    pub(in crate::acp) default_model: ModelId,
    pub(in crate::acp) toggles: Toggles,
    /// Which providers are signed in, once read. Until then only the active one is listed.
    pub(in crate::acp) providers: Option<Vec<ProviderStatus>>,
}

/// The options the editor is offered for `session`: the model grouped by provider, the mode, and
/// the two toggles when the editor shows them.
pub(in crate::acp) fn config_options(session: &Session, offer: &Offer) -> Vec<SessionConfigOption> {
    let mut options = vec![model_option(session, offer), mode_option(session, offer)];
    if offer.toggles == Toggles::Supported {
        options.push(
            SessionConfigOption::boolean(YOLO, "Yolo Mode", session.yolo()).description(
                "Shell calls skip approval, except a program at a path outside the workspace",
            ),
        );
        options.push(
            SessionConfigOption::boolean(AUTO_APPROVAL, "Auto Approval", session.auto_approval())
                .description("A model reviews the calls that wait for approval"),
        );
    }
    options
}

/// The model a Client shows: the one the Session stored, else the saved one.
fn active_model(session: &Session, offer: &Offer) -> ModelId {
    stored_model(session)
        .cloned()
        .or_else(|| {
            session
                .live()
                .config()
                .map(|config| config.effective_model())
        })
        .unwrap_or_else(|| offer.default_model.clone())
}

fn model_option(session: &Session, offer: &Offer) -> SessionConfigOption {
    let active = active_model(session, offer);
    let active_provider = active.provider();
    // The Daemon's own list of profiles; until it is read, only the active one.
    let mut providers: Vec<ProviderId> = offer
        .providers
        .iter()
        .flatten()
        .map(|status| status.kind.clone())
        .collect();
    if !providers.contains(&active_provider) {
        providers.push(active_provider.clone());
    }
    // The table's profiles in name order, then `claude-agent`: the order of `ProviderKind::all`.
    providers.sort_by_key(|id| (id.as_str() == CLAUDE_AGENT_PROVIDER, id.clone()));
    let groups = providers
        .iter()
        .filter(|id| **id == active_provider || signed_in(offer, id))
        .map(|id| {
            let mut models = models_for_provider(id.as_str());
            if *id == active_provider && !models.contains(&active) {
                models.insert(0, active.clone());
            }
            let options = models
                .iter()
                .map(|model| SessionConfigSelectOption::new(model.to_string(), model.model()))
                .collect();
            SessionConfigSelectGroup::new(id.to_string(), id.to_string(), options)
        })
        .collect::<Vec<_>>();
    SessionConfigOption::select(MODEL, "Model", active.to_string(), groups)
        .category(SessionConfigOptionCategory::Model)
}

fn signed_in(offer: &Offer, id: &ProviderId) -> bool {
    offer
        .providers
        .iter()
        .flatten()
        .any(|status| status.kind == *id && matches!(status.status, CredentialStatus::Available))
}

fn mode_option(session: &Session, offer: &Offer) -> SessionConfigOption {
    // The loop publishes its mode once it has started: until then it is the first one.
    let current = match session.live().mode() {
        "" => offer.modes.first().map_or("", |mode| mode.id.as_str()),
        mode => mode,
    };
    let options: Vec<_> = offer
        .modes
        .iter()
        .map(|mode| SessionConfigSelectOption::new(mode.id.clone(), mode.label.clone()))
        .collect();
    SessionConfigOption::select(MODE, "Mode", current.to_owned(), options)
        .category(SessionConfigOptionCategory::Mode)
}

/// The action the editor's change of option `id` to `value` asks for. A value that is not one of
/// the option's kind, or a model that is not provider-qualified, is the editor's error; whether
/// the Agent accepts it is its own.
pub(in crate::acp) fn option_action(
    id: &str,
    value: &SessionConfigOptionValue,
) -> Result<Action, Error> {
    let choice = || {
        value
            .as_value_id()
            .map(|value| value.to_string())
            .ok_or_else(|| invalid_params(format!("{id} takes a choice")))
    };
    let toggle = || {
        value
            .as_bool()
            .ok_or_else(|| invalid_params(format!("{id} takes on or off")))
    };
    match id {
        MODEL => {
            let model = choice()?
                .parse()
                .map_err(|error| invalid_params(format!("{error}")))?;
            Ok(Action::SetModel(model))
        }
        MODE => Ok(Action::SetMode(choice()?)),
        YOLO => Ok(Action::SetYolo(toggle()?)),
        AUTO_APPROVAL => Ok(Action::SetAutoApproval(toggle()?)),
        other => Err(invalid_params(format!("unknown option {other}"))),
    }
}

/// What an editor with no on/off options is told when a Session opens with Yolo Mode or Auto
/// Approval on, which it would otherwise not show. `None` when both are off.
pub(in crate::acp) fn toggles_notice(session: &Session) -> Option<String> {
    let on: Vec<&str> = [
        (session.yolo(), "Yolo Mode"),
        (session.auto_approval(), "Auto Approval"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    (!on.is_empty()).then(|| {
        let (verb, change) = if on.len() == 1 {
            ("is", "it")
        } else {
            ("are", "them")
        };
        format!(
            "{} {verb} on in this session. This editor cannot show on/off options, so change {change} in the miso terminal UI.",
            on.join(" and ")
        )
    })
}

//! The Trust step: before a thread opens, an undecided folder is asked about once, in the editor.
//!
//! The question is asked on a temporary new Session, which brings the saved decisions, as a form
//! attached to the editor's still unanswered `session/new`, `load` or `resume`. An answer is saved,
//! and the step waits until the Live Config shows it, because a save is accepted before it is
//! written. Then, on the same connection, the Session the editor asked for is opened: a stored one
//! for the first time, or a fresh one when a new Session was trusted, so that its Sandbox reads the
//! decision. Dismissing the form saves nothing and the thread continues untrusted.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::RequestId as EditorRequest;
use agent_client_protocol::{Client, Error};
use uuid::Uuid;

use super::Reach;
use crate::acp::convert;
use crate::acp::threads::{off_thread, refused};
use crate::agent::protocol::{Action, Reply, RequestId};
use crate::agent::types::LiveChange;
use crate::client::{Client as Daemon, ConnectError, Inbound, Seated};
use crate::config::{ConfigState, DirectoryTrust, Setting, SettingKey, TrustKey, TrustStanding};
use crate::protocol::{
    AttachParams, ClientCall, ClientMessage, OpenParams, OpenStart, RequestParams, RpcError,
    SandboxStatus, ServerError, ServerMessage, ServerResult, Update,
};

/// How long the Daemon has to answer one call or publish a save.
const PATIENCE: Duration = Duration::from_secs(10);
/// How often the connection is read while it is waited on.
const POLL: Duration = Duration::from_millis(5);

/// Said when the answer may not reach the Session the editor opened: one that is live in another
/// Client, or in another folder, keeps the Sandbox it started with.
const APPLIES_LATER: &str = "Trusted. A session that is already open elsewhere, or in another \
folder, applies it when it next starts.";

/// What the step leaves: the Session the thread follows, how to reach it again, and what the
/// editor is told of the step.
pub(in crate::acp) struct Settled {
    pub(in crate::acp) seated: Seated,
    pub(in crate::acp) reach: Reach,
    pub(in crate::acp) said: Option<String>,
}

/// Runs the step for the open call `request`, which asked for `start`, on `first`: a new Session
/// opened for it. Without a question to ask, `first` is the thread's, unless the editor asked for
/// a stored Session, which is opened in its place. `home` is never asked about.
pub(in crate::acp) async fn settle(
    cx: &ConnectionTo<Client>,
    request: &EditorRequest,
    start: &OpenStart,
    home: Option<&Path>,
    (mut seated, reach): (Seated, Reach),
) -> Result<Settled, Error> {
    let mut said = None;
    let mut trusted = false;
    if let Some(key) = undecided(&seated, home) {
        let root = seated.opened.origin.workspace_root().to_path_buf();
        if let Some(answer) = ask(cx, request, &root).await {
            let session = seated.opened.session_id;
            let (back, saved) = off_thread(move || {
                let saved = save(&mut seated.client, session, key, answer);
                (seated, saved)
            })
            .await?;
            seated = back;
            match saved {
                Ok(()) => trusted = answer == DirectoryTrust::Trusted,
                Err(SaveFailure::Lost) => {
                    return Err(refused(&ConnectError::Open("lost the daemon".into())));
                }
                Err(SaveFailure::Failed(why)) => {
                    said = Some(format!(
                        "Could not save the trust answer ({why}). This folder stays untrusted."
                    ));
                }
            }
        }
    }
    let again = match start {
        OpenStart::New => trusted.then_some(OpenStart::New),
        stored => Some(stored.clone()),
    };
    let Some(start) = again else {
        return Ok(Settled {
            seated,
            reach,
            said,
        });
    };
    if trusted && matches!(start, OpenStart::Resume { .. }) {
        said = Some(APPLIES_LATER.to_owned());
    }
    let open = OpenParams {
        start,
        ..reach.open.clone()
    };
    let seated = off_thread(move || reopen(seated, open))
        .await?
        .map_err(|error| refused(&error))?;
    Ok(Settled {
        seated,
        reach,
        said,
    })
}

/// The folder's key when the question is to be asked: a Sandbox is active, and the Live Config
/// holds no decision for a Workspace Root that is not HOME or one of its parents.
fn undecided(seated: &Seated, home: Option<&Path>) -> Option<TrustKey> {
    let active = matches!(
        seated.opened.catalogs.sandbox,
        SandboxStatus::On(_) | SandboxStatus::Prompt(_)
    );
    // Without a Live Config there is nothing to show that a save was written.
    let config = seated
        .snapshot
        .live
        .iter()
        .rev()
        .find_map(|change| match change {
            LiveChange::Config(config) => Some(config),
            _ => None,
        })?;
    // As the Daemon keys its own decisions.
    let root = seated.opened.origin.workspace_root();
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    match TrustStanding::of(&root, home, &config.saved.projects) {
        TrustStanding::Undecided(key) if active => Some(key),
        _ => None,
    }
}

/// Asks the editor, and returns what it decided: nothing when it dismissed the form or failed to
/// show it.
async fn ask(
    cx: &ConnectionTo<Client>,
    request: &EditorRequest,
    root: &Path,
) -> Option<DirectoryTrust> {
    let form = convert::trust_form(request, root);
    match cx.send_request(form).block_task().await {
        Ok(response) => convert::trust_answer(&response.action),
        Err(error) => {
            tracing::warn!(%error, "the editor's answer to the trust question failed");
            None
        }
    }
}

/// Why a save did not happen. A lost Daemon leaves no connection to continue on.
enum SaveFailure {
    Lost,
    Failed(String),
}

/// Saves `trust` for `key` through the Session `session_id` and waits until the Live Config shows
/// it or the failure to save.
fn save(
    client: &mut Daemon,
    session_id: Uuid,
    key: TrustKey,
    trust: DirectoryTrust,
) -> Result<(), SaveFailure> {
    let id = RequestId::new_v4();
    let action = Action::SetSetting(Setting::ProjectTrust(key.clone(), trust));
    let call = ClientCall::Request(RequestParams { session_id, action });
    client
        .send(&ClientMessage { id, call })
        .map_err(|error| SaveFailure::Failed(error.to_string()))?;
    wait(client, |inbound| match inbound {
        Inbound::Message(ServerMessage::SessionUpdate {
            session_id: from,
            update:
                Update::Live {
                    change: LiveChange::Config(config),
                    ..
                },
        }) if from == session_id => shown(&config, &key, trust),
        Inbound::Message(ServerMessage::Result {
            id: answered,
            result: ServerResult::Reply(Reply::Rejected { reason }),
        }) if answered == id => Some(Err(SaveFailure::Failed(reason.to_string()))),
        Inbound::Message(ServerMessage::Result {
            id: answered,
            result: ServerResult::Reply(Reply::Failed { message }),
        }) if answered == id => Some(Err(SaveFailure::Failed(message))),
        Inbound::Message(ServerMessage::Error {
            id: Some(answered),
            error,
        }) if answered == id => Some(Err(SaveFailure::Failed(error.to_string()))),
        Inbound::Disconnected(_) => Some(Err(SaveFailure::Lost)),
        _ => None,
    })
    .map_err(SaveFailure::Failed)?
}

/// How `config` settles the save of `trust` for `key`, once it does.
fn shown(
    config: &ConfigState,
    key: &TrustKey,
    trust: DirectoryTrust,
) -> Option<Result<(), SaveFailure>> {
    if config.saved.projects.get(key) == Some(&trust) {
        return Some(Ok(()));
    }
    match config.save_error.as_deref() {
        Some((SettingKey::ProjectTrust, message)) => {
            Some(Err(SaveFailure::Failed(message.clone())))
        }
        _ => None,
    }
}

/// Opens the Session `open` names on the connection of `seated` and attaches to it.
fn reopen(mut seated: Seated, open: OpenParams) -> Result<Seated, ConnectError> {
    let ServerResult::Opened(opened) = call(&mut seated.client, ClientCall::Open(open))? else {
        return Err(ConnectError::Open(
            "the daemon answered open with something else".into(),
        ));
    };
    let attach = ClientCall::Attach(AttachParams {
        session_id: opened.session_id,
    });
    let ServerResult::Snapshot(snapshot) = call(&mut seated.client, attach)? else {
        return Err(ConnectError::Open(
            "the daemon answered attach with something else".into(),
        ));
    };
    Ok(Seated {
        opened,
        snapshot,
        ..seated
    })
}

/// Sends `call` and waits for its answer, or for its refusal. What else arrives meanwhile is
/// dropped, as nothing else is due before the Session is attached: a Session the Daemon does not
/// hold is `NotFound`.
fn call(client: &mut Daemon, call: ClientCall) -> Result<ServerResult, ConnectError> {
    let id = Uuid::new_v4();
    client
        .send(&ClientMessage { id, call })
        .map_err(|error| ConnectError::Open(error.to_string()))?;
    wait(client, |inbound| match inbound {
        Inbound::Message(ServerMessage::Result {
            id: answered,
            result,
        }) if answered == id => Some(Ok(result)),
        Inbound::Message(ServerMessage::Error {
            id: Some(answered),
            error,
        }) if answered == id => Some(Err(match error {
            RpcError::Server(ServerError::NotFound { message }) => ConnectError::NotFound(message),
            other => ConnectError::Open(other.to_string()),
        })),
        Inbound::Disconnected(_) => Some(Err(ConnectError::Open("lost the daemon".into()))),
        _ => None,
    })
    .map_err(ConnectError::Open)?
}

/// Reads `client` until `read` is done with a message, for at most `PATIENCE`.
fn wait<T>(client: &Daemon, mut read: impl FnMut(Inbound) -> Option<T>) -> Result<T, String> {
    let until = Instant::now() + PATIENCE;
    loop {
        for inbound in client.drain() {
            if let Some(done) = read(inbound) {
                return Ok(done);
            }
        }
        if Instant::now() >= until {
            return Err("the daemon did not answer".to_owned());
        }
        thread::sleep(POLL);
    }
}

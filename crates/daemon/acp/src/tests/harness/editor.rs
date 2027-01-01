//! The editor: an SDK client on one end of `Channel::duplex()`, the agent on the other.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::Responder;
use agent_client_protocol::v1::schema::{
    BooleanConfigOptionCapabilities, CancelNotification, ClientCapabilities,
    ClientSessionCapabilities, ContentBlock, CreateElicitationRequest, CreateElicitationResponse,
    ElicitationAcceptAction, ElicitationAction, ElicitationCapabilities, ElicitationContentValue,
    ElicitationFormCapabilities, ElicitationMode, ElicitationSchema, InitializeRequest,
    ListSessionsRequest, LoadSessionRequest, NewSessionRequest, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigOption, SessionConfigOptionValue,
    SessionConfigOptionsCapabilities, SessionId, SessionInfo, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, StopReason, SubagentCapabilities,
};
use agent_client_protocol::{Agent, Channel, Client, Error, JsonRpcRequest};
use tokio::sync::{mpsc as tokio_mpsc, oneshot};
use tokio::task::JoinHandle;

use super::within;
use crate::agent;
use crate::threads::Threads;

/// What the editor sees, in the order it arrives.
#[derive(Debug)]
pub(crate) enum Seen {
    /// The answer to a call that opened a thread: `session/new`, `session/load` or
    /// `session/resume`, with the session id it opened.
    Opened(SessionId),
    Update(Box<SessionNotification>),
    /// The answer to `session/prompt`.
    Answered(Result<StopReason, Error>),
    /// A `session/request_permission` the agent sent.
    Asked(Box<Asked>),
    /// An `elicitation/create` the agent sent.
    Form(Box<Form>),
}

/// A form the editor was asked to show, which the test answers or sees withdrawn.
pub(crate) struct Form {
    pub(crate) request: CreateElicitationRequest,
    responder: Responder<CreateElicitationResponse>,
}

impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.request.fmt(f)
    }
}

impl Form {
    /// The fields of the form, by name, which sort in the order the editor shows them.
    pub(crate) fn schema(&self) -> &ElicitationSchema {
        let ElicitationMode::Form(form) = &self.request.mode else {
            panic!("the agent asks for a form");
        };
        &form.requested_schema
    }

    /// Accepts with `fields`, which need not be ones the form asked for.
    pub(crate) fn accept(self, fields: &[(&str, &str)]) {
        let content: BTreeMap<_, _> = fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), ElicitationContentValue::from(*value)))
            .collect();
        self.answer(ElicitationAction::Accept(
            ElicitationAcceptAction::new().content(content),
        ));
    }

    pub(crate) fn answer(self, action: ElicitationAction) {
        self.responder
            .respond(CreateElicitationResponse::new(action))
            .unwrap();
    }

    /// Answers with an error, as an editor that failed to show the form.
    pub(crate) fn fail(self) {
        self.responder
            .respond_with_error(Error::internal_error())
            .unwrap();
    }

    /// Waits until the agent withdraws the request.
    pub(crate) async fn withdrawn(&self) {
        within(
            "the form to be withdrawn",
            self.responder.cancellation().cancelled(),
        )
        .await;
    }
}

/// A permission request the editor was asked, which the test answers or sees withdrawn.
pub(crate) struct Asked {
    pub(crate) request: RequestPermissionRequest,
    responder: Responder<RequestPermissionResponse>,
}

impl std::fmt::Debug for Asked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.request.fmt(f)
    }
}

impl Asked {
    /// Answers with the option `id`, which need not be one that was offered.
    pub(crate) fn select(self, id: &str) {
        self.answer(RequestPermissionOutcome::Selected(
            SelectedPermissionOutcome::new(id.to_owned()),
        ));
    }

    pub(crate) fn answer(self, outcome: RequestPermissionOutcome) {
        self.responder
            .respond(RequestPermissionResponse::new(outcome))
            .unwrap();
    }

    /// Answers with an error, as an editor that failed to show the request.
    pub(crate) fn fail(self) {
        self.responder
            .respond_with_error(Error::internal_error())
            .unwrap();
    }

    /// Waits until the agent withdraws the request.
    pub(crate) async fn withdrawn(&self) {
        within(
            "the request to be withdrawn",
            self.responder.cancellation().cancelled(),
        )
        .await;
    }
}

/// An editor: an SDK client on one end of `Channel::duplex()`, the agent on the other.
pub(crate) struct Editor {
    cx: ConnectionTo<Agent>,
    seen: tokio_mpsc::UnboundedReceiver<Seen>,
    log: tokio_mpsc::UnboundedSender<Seen>,
    hang_up: oneshot::Sender<()>,
    editor: JoinHandle<Result<(), Error>>,
    agent: JoinHandle<Result<(), Error>>,
}

impl Editor {
    /// An editor that shows no forms.
    pub(crate) async fn connect(threads: &Threads) -> Self {
        Self::connect_with(threads, ClientCapabilities::new()).await
    }

    /// An editor that shows forms.
    pub(crate) async fn connect_with_forms(threads: &Threads) -> Self {
        Self::connect_with(threads, with_forms()).await
    }

    /// An editor that says it has `capabilities` when it initializes.
    pub(crate) async fn connect_with(threads: &Threads, capabilities: ClientCapabilities) -> Self {
        let (agent_end, editor_end) = Channel::duplex();
        let agent = tokio::spawn(agent::serve(agent_end, threads.clone()));
        let (log, seen) = tokio_mpsc::unbounded_channel();
        let (ready, cx) = oneshot::channel();
        let (hang_up, hung_up) = oneshot::channel::<()>();
        let updates = log.clone();
        let asks = log.clone();
        let forms = log.clone();
        let editor = tokio::spawn(
            Client
                .v1()
                .on_receive_request(
                    async move |request: RequestPermissionRequest, responder, _cx| {
                        let asked = Asked { request, responder };
                        let _ = asks.send(Seen::Asked(Box::new(asked)));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: CreateElicitationRequest, responder, _cx| {
                        let form = Form { request, responder };
                        let _ = forms.send(Seen::Form(Box::new(form)));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        let _ = updates.send(Seen::Update(Box::new(notification)));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .connect_with(editor_end, async move |cx: ConnectionTo<Agent>| {
                    let _ = ready.send(cx);
                    let _ = hung_up.await;
                    Ok(())
                }),
        );
        let cx = within("the editor to connect", cx).await.unwrap();
        let initialize =
            InitializeRequest::new(ProtocolVersion::V1).client_capabilities(capabilities);
        within("initialize", cx.send_request(initialize).block_task())
            .await
            .unwrap();
        Self {
            cx,
            seen,
            log,
            hang_up,
            editor,
            agent,
        }
    }

    /// `session/new`, which must be answered.
    pub(crate) async fn new_session(&self, cwd: &Path) -> SessionId {
        self.try_new_session(NewSessionRequest::new(cwd))
            .await
            .expect("session/new is answered")
    }

    /// `session/new` as a call that may be refused. The answer is logged among the updates, in the
    /// order the editor reads it.
    pub(crate) async fn try_new_session(
        &self,
        request: NewSessionRequest,
    ) -> Result<SessionId, Error> {
        let opened = self.new_session_response(request).await?;
        Ok(opened.0)
    }

    /// `session/new`, which must be answered: the session id and the config options it came with.
    pub(crate) async fn new_session_options(
        &self,
        cwd: &Path,
    ) -> (SessionId, Vec<SessionConfigOption>) {
        self.new_session_response(NewSessionRequest::new(cwd))
            .await
            .expect("session/new is answered")
    }

    async fn new_session_response(
        &self,
        request: NewSessionRequest,
    ) -> Result<(SessionId, Vec<SessionConfigOption>), Error> {
        let (answer, answered) = oneshot::channel();
        let log = self.log.clone();
        self.cx
            .prepare_request(request)
            .on_receiving_result(move |result| async move {
                if let Ok(response) = &result {
                    let _ = log.send(Seen::Opened(response.session_id.clone()));
                }
                let _ = answer.send(result.map(|response| {
                    (
                        response.session_id,
                        response.config_options.unwrap_or_default(),
                    )
                }));
                Ok(())
            })
            .unwrap();
        within("session/new", answered).await.unwrap()
    }

    /// `session/set_config_option`, sent without waiting for its answer.
    pub(crate) fn set_option(
        &self,
        session: &SessionId,
        option: &str,
        value: impl Into<SessionConfigOptionValue>,
    ) -> Changed {
        let (answer, answered) = oneshot::channel();
        self.cx
            .prepare_request(SetSessionConfigOptionRequest::new(
                session.clone(),
                option.to_owned(),
                value,
            ))
            .on_receiving_result(move |result| async move {
                let _ = answer.send(result.map(|response| response.config_options));
                Ok(())
            })
            .unwrap();
        Changed(answered)
    }

    /// `session/new`, sent without waiting for its answer, which the Daemon or the editor's form
    /// may be waited on first.
    pub(crate) fn start_new(&self, cwd: &Path) -> Opening {
        self.start(NewSessionRequest::new(cwd), |response| response.session_id)
    }

    /// `session/load`, sent without waiting for its answer.
    pub(crate) fn start_load(&self, id: &SessionId, cwd: &Path) -> Opening {
        let asked = id.clone();
        self.start(LoadSessionRequest::new(id.clone(), cwd), move |_| asked)
    }

    /// `session/load`, sent without waiting; the config options its answer carries come on the
    /// receiver.
    pub(crate) fn start_load_options(
        &self,
        id: &SessionId,
        cwd: &Path,
    ) -> oneshot::Receiver<Vec<SessionConfigOption>> {
        let (answer, answered) = oneshot::channel();
        self.cx
            .prepare_request(LoadSessionRequest::new(id.clone(), cwd))
            .on_receiving_result(move |result| async move {
                if let Ok(response) = result {
                    let _ = answer.send(response.config_options.unwrap_or_default());
                }
                Ok(())
            })
            .unwrap();
        answered
    }

    /// `session/resume`, sent without waiting for its answer.
    pub(crate) fn start_resume(&self, id: &SessionId, cwd: &Path) -> Opening {
        let asked = id.clone();
        self.start(ResumeSessionRequest::new(id.clone(), cwd), move |_| asked)
    }

    fn start<R: JsonRpcRequest>(
        &self,
        request: R,
        opened: impl FnOnce(R::Response) -> SessionId + Send + 'static,
    ) -> Opening {
        let (answer, answered) = oneshot::channel();
        let log = self.log.clone();
        self.cx
            .prepare_request(request)
            .on_receiving_result(move |result| async move {
                let result = result.map(opened);
                if let Ok(id) = &result {
                    let _ = log.send(Seen::Opened(id.clone()));
                }
                let _ = answer.send(result);
                Ok(())
            })
            .unwrap();
        Opening(answered)
    }

    /// `session/new` with `params` as they are, which may not be a request at all.
    pub(crate) async fn new_session_with(&self, params: serde_json::Value) -> Result<(), Error> {
        let request = agent_client_protocol::UntypedMessage::new("session/new", params)?;
        within("session/new", self.cx.send_request(request).block_task())
            .await
            .map(drop)
    }

    /// `session/load`, which may be refused.
    pub(crate) async fn load(&self, id: &SessionId, cwd: &Path) -> Result<(), Error> {
        let (answer, answered) = oneshot::channel();
        let (log, opened) = (self.log.clone(), id.clone());
        self.cx
            .prepare_request(LoadSessionRequest::new(id.clone(), cwd))
            .on_receiving_result(move |result| async move {
                if result.is_ok() {
                    let _ = log.send(Seen::Opened(opened));
                }
                let _ = answer.send(result.map(drop));
                Ok(())
            })
            .unwrap();
        within("session/load", answered).await.unwrap()
    }

    /// `session/resume`, which may be refused.
    pub(crate) async fn resume(&self, id: &SessionId, cwd: &Path) -> Result<(), Error> {
        let (answer, answered) = oneshot::channel();
        let (log, opened) = (self.log.clone(), id.clone());
        self.cx
            .prepare_request(ResumeSessionRequest::new(id.clone(), cwd))
            .on_receiving_result(move |result| async move {
                if result.is_ok() {
                    let _ = log.send(Seen::Opened(opened));
                }
                let _ = answer.send(result.map(drop));
                Ok(())
            })
            .unwrap();
        within("session/resume", answered).await.unwrap()
    }

    /// `session/list`, for `cwd` or for every Project; it may be refused.
    pub(crate) async fn list(&self, cwd: Option<&Path>) -> Result<Vec<SessionInfo>, Error> {
        let request = ListSessionsRequest::new().cwd(cwd.map(Path::to_path_buf));
        within("session/list", self.cx.send_request(request).block_task())
            .await
            .map(|response| response.sessions)
    }

    /// `session/prompt` with `text` as one block, sent without waiting for its answer, which is
    /// logged among the updates, in the order the editor reads it.
    pub(crate) fn prompt(&self, session: &SessionId, text: &str) -> Prompted {
        self.prompt_blocks(session, vec![ContentBlock::from(text)])
    }

    pub(crate) fn prompt_blocks(&self, session: &SessionId, blocks: Vec<ContentBlock>) -> Prompted {
        let (answer, answered) = oneshot::channel();
        let log = self.log.clone();
        self.cx
            .prepare_request(PromptRequest::new(session.clone(), blocks))
            .on_receiving_result(move |result| async move {
                let result = result.map(|response| response.stop_reason);
                let _ = log.send(Seen::Answered(result.clone()));
                let _ = answer.send(result);
                Ok(())
            })
            .unwrap();
        Prompted(answered)
    }

    /// `session/cancel`, a notification.
    pub(crate) fn cancel(&self, session: &SessionId) {
        self.cx
            .send_notification(CancelNotification::new(session.clone()))
            .unwrap();
    }

    pub(crate) async fn next(&mut self) -> Seen {
        within("the editor to be sent something", self.seen.recv())
            .await
            .expect("the editor's log is open")
    }

    /// The next thing the editor is sent, if it comes within `wait`.
    pub(crate) async fn next_within(&mut self, wait: Duration) -> Option<Seen> {
        tokio::time::timeout(wait, self.seen.recv())
            .await
            .ok()
            .map(|seen| seen.expect("the editor's log is open"))
    }

    /// The next `n` updates, passing over the answers to `session/new`.
    pub(crate) async fn updates(&mut self, n: usize) -> Vec<SessionNotification> {
        let mut updates = Vec::new();
        while updates.len() < n {
            if let Seen::Update(notification) = self.next().await {
                updates.push(*notification);
            }
        }
        updates
    }

    /// What the editor reads up to its next answer to an opening call or a prompt: the updates
    /// before it, and it.
    pub(crate) async fn until_answer(&mut self) -> (Vec<SessionNotification>, Seen) {
        let mut updates = Vec::new();
        loop {
            match self.next().await {
                Seen::Update(update) => updates.push(*update),
                answer => return (updates, answer),
            }
        }
    }

    /// The next thing the editor sees, which must be a permission request, with the updates before
    /// it.
    pub(crate) async fn asked(&mut self) -> (Vec<SessionNotification>, Asked) {
        let mut updates = Vec::new();
        loop {
            match self.next().await {
                Seen::Update(update) => updates.push(*update),
                Seen::Asked(asked) => return (updates, *asked),
                Seen::Opened(_) => {}
                other => panic!("expected a permission request, saw {other:?}"),
            }
        }
    }

    /// The next thing the editor sees, which must be a form, with the updates before it.
    pub(crate) async fn form(&mut self) -> (Vec<SessionNotification>, Form) {
        let mut updates = Vec::new();
        loop {
            match self.next().await {
                Seen::Update(update) => updates.push(*update),
                Seen::Form(form) => return (updates, *form),
                Seen::Opened(_) => {}
                other => panic!("expected a form, saw {other:?}"),
            }
        }
    }

    /// Reads what the editor is sent until an update says `marker`, and fails if a request or an
    /// answer comes first: whatever the agent would have sent before it has been sent by then,
    /// so this needs no wait.
    pub(crate) async fn nothing_before(&mut self, marker: &str) {
        loop {
            match self.next().await {
                Seen::Update(update) if chunk_text(&update.update) == Some(marker) => return,
                Seen::Update(_) | Seen::Opened(_) => {}
                other => panic!("{other:?} came before {marker:?}"),
            }
        }
    }

    /// Hangs up as an editor does when it exits, and returns how the agent's connection ended.
    pub(crate) async fn hang_up(self) -> Result<(), Error> {
        let Self {
            hang_up,
            editor,
            agent,
            ..
        } = self;
        drop(hang_up);
        within("the editor to end", editor).await.unwrap().unwrap();
        within("the agent to end", agent).await.unwrap()
    }
}

/// A `session/prompt` that has been sent.
pub(crate) struct Prompted(oneshot::Receiver<Result<StopReason, Error>>);

impl Prompted {
    /// The answer, which must come.
    pub(crate) async fn answer(self) -> Result<StopReason, Error> {
        within("the prompt to be answered", self.0).await.unwrap()
    }

    /// The answer, if it has come.
    pub(crate) fn answered(&mut self) -> Option<Result<StopReason, Error>> {
        self.0.try_recv().ok()
    }

    /// Whether the prompt is still unanswered after a moment.
    pub(crate) async fn still_open(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(150), &mut self.0)
            .await
            .is_err()
    }
}

/// A `session/new`, `load` or `resume` that has been sent.
pub(crate) struct Opening(oneshot::Receiver<Result<SessionId, Error>>);

impl Opening {
    /// The answer, which must come: the id of the thread, or why it was refused.
    pub(crate) async fn answer(self) -> Result<SessionId, Error> {
        within("the opening call to be answered", self.0)
            .await
            .unwrap()
    }

    /// Whether the call is still unanswered after a moment.
    pub(crate) async fn still_open(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(150), &mut self.0)
            .await
            .is_err()
    }
}

/// A `session/set_config_option` that has been sent.
pub(crate) struct Changed(oneshot::Receiver<Result<Vec<SessionConfigOption>, Error>>);

impl Changed {
    /// The answer, which must come: the options as they are, or why the change was refused.
    pub(crate) async fn answer(self) -> Result<Vec<SessionConfigOption>, Error> {
        within("the change to be answered", self.0).await.unwrap()
    }
}

/// Capabilities that include forms.
pub(crate) fn with_forms() -> ClientCapabilities {
    let forms = ElicitationCapabilities::new().form(ElicitationFormCapabilities::new());
    ClientCapabilities::new().elicitation(forms)
}

/// The text of a chunk update.
pub(crate) fn chunk_text(update: &SessionUpdate) -> Option<&str> {
    use agent_client_protocol::v1::schema::ContentBlock;
    let (SessionUpdate::UserMessageChunk(chunk)
    | SessionUpdate::AgentMessageChunk(chunk)
    | SessionUpdate::AgentThoughtChunk(chunk)) = update
    else {
        return None;
    };
    match &chunk.content {
        ContentBlock::Text(text) => Some(&text.text),
        _ => None,
    }
}

/// Capabilities that include on/off options.
pub(crate) fn with_toggles() -> ClientCapabilities {
    let options =
        SessionConfigOptionsCapabilities::new().boolean(BooleanConfigOptionCapabilities::new());
    ClientCapabilities::new().session(ClientSessionCapabilities::new().config_options(options))
}

/// Capabilities that include child threads.
pub(crate) fn with_subagents() -> ClientCapabilities {
    ClientCapabilities::new().subagents(SubagentCapabilities::new())
}

//! The ACP end of `miso acp`: registers the handlers and negotiates v1.
//!
//! `session/new`, `session/list`, `session/load`, `session/resume`, `session/prompt`,
//! `session/cancel` and `session/set_config_option` are the session methods so far: the SDK
//! answers the other requests method-not-found.

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, CancelNotification, Implementation, InitializeRequest, InitializeResponse,
    ListSessionsRequest, LoadSessionRequest, NewSessionRequest, PromptRequest,
    ResumeSessionRequest, SessionCapabilities, SessionListCapabilities, SessionResumeCapabilities,
    SetSessionConfigOptionRequest,
};
use agent_client_protocol::{Agent, ConnectTo, Result};

use super::threads::Threads;

/// Serves ACP v1 over `transport` until the peer hangs up. The threads end with the connection and
/// let go of theirs; the Daemon finishes whatever they were running.
pub(super) async fn serve(
    transport: impl ConnectTo<Agent> + 'static,
    threads: Threads,
) -> Result<()> {
    let initializes = threads.clone();
    let (loads, resumes, lists) = (threads.clone(), threads.clone(), threads.clone());
    let prompts = threads.clone();
    let cancels = threads.clone();
    let options = threads.clone();
    Agent
        .v1()
        .name("miso")
        .on_receive_request(
            // A newer client version is answered with ours, which the client may then refuse.
            async move |request: InitializeRequest, responder, _| {
                initializes.initialized(&request.client_capabilities);
                responder.respond(
                    InitializeResponse::new(ProtocolVersion::V1)
                        .agent_capabilities(
                            AgentCapabilities::new()
                                .load_session(true)
                                .session_capabilities(
                                    SessionCapabilities::new()
                                        .list(SessionListCapabilities::new())
                                        .resume(SessionResumeCapabilities::new()),
                                ),
                        )
                        .agent_info(Implementation::new("miso", env!("CARGO_PKG_VERSION"))),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            // The open waits for the Daemon, so it runs off the dispatch loop.
            async move |request: NewSessionRequest, responder, cx| {
                cx.spawn(threads.clone().new_session(request, responder, cx.clone()))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            // Like `session/new`, the open waits for the Daemon, and the replay goes out before the
            // answer from the same task.
            async move |request: LoadSessionRequest, responder, cx| {
                cx.spawn(loads.clone().load_session(request, responder, cx.clone()))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: ResumeSessionRequest, responder, cx| {
                cx.spawn(
                    resumes
                        .clone()
                        .resume_session(request, responder, cx.clone()),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            // The listing asks the Daemon, so it runs off the dispatch loop too.
            async move |request: ListSessionsRequest, responder, cx| {
                cx.spawn(lists.clone().list_sessions(request, responder))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            // The thread answers when the prompt has ended, so nothing here waits.
            async move |request: PromptRequest, responder, _| prompts.prompt(request, responder),
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            // The Daemon answers when it has decided, so nothing here waits.
            async move |request: SetSessionConfigOptionRequest, responder, _| {
                options.set_config_option(request, responder)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |notification: CancelNotification, _| {
                cancels.cancel(&notification.session_id);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(transport)
        .await
}

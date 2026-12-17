//! The ACP end of `miso acp`: registers the handlers and negotiates v1.
//!
//! Only `session/new`, `session/prompt` and `session/cancel` are session methods so far: the SDK
//! answers the other requests method-not-found.

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, CancelNotification, Implementation, InitializeRequest, InitializeResponse,
    NewSessionRequest, PromptRequest, SessionCapabilities, SessionListCapabilities,
    SessionResumeCapabilities,
};
use agent_client_protocol::{Agent, ConnectTo, Result};

use super::thread::Threads;

/// Serves ACP v1 over `transport` until the peer hangs up. The threads end with the connection and
/// let go of theirs; the Daemon finishes whatever they were running.
pub(super) async fn serve(
    transport: impl ConnectTo<Agent> + 'static,
    threads: Threads,
) -> Result<()> {
    let prompts = threads.clone();
    let cancels = threads.clone();
    Agent
        .v1()
        .name("miso")
        .on_receive_request(
            // A newer client version is answered with ours, which the client may then refuse.
            async move |_: InitializeRequest, responder, _| {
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
            // The thread answers when the prompt has ended, so nothing here waits.
            async move |request: PromptRequest, responder, _| prompts.prompt(request, responder),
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

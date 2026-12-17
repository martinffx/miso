//! The ACP end of `miso acp`: registers the handlers and negotiates v1.
//!
//! Session methods are not registered yet, so the SDK answers them method-not-found.

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, Implementation, InitializeRequest, InitializeResponse, SessionCapabilities,
    SessionListCapabilities, SessionResumeCapabilities,
};
use agent_client_protocol::{Agent, ConnectTo, Result};

/// Serves ACP v1 over `transport` until the peer hangs up.
pub(super) async fn serve(transport: impl ConnectTo<Agent> + 'static) -> Result<()> {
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
        .connect_to(transport)
        .await
}

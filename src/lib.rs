#[cfg(not(unix))]
compile_error!("miso supports Unix targets only");

pub mod acp;
pub(crate) mod agent;
pub mod app;
pub mod auth {
    #[cfg(test)]
    pub(crate) use miso_core::config::{OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER};
    pub(crate) use miso_core::credentials::CredentialStatus;
    pub use miso_provider_http::{
        AuthError, AuthRecord, AuthStore, OAuthCredentials, ResolvedAuth, SecretValue,
        auth_store_path, load_auth_store, load_auth_store_for, remove_auth_records,
        resolve_credentials_for_provider, resolve_credentials_for_startup,
        resolve_credentials_for_startup_with, store_openai_oauth_record, store_openrouter_api_key,
    };
    pub mod openai_oauth {
        pub use miso_provider_http::{RefreshTokenResponse, authorize_and_store};
    }
}
pub mod cli;
pub(crate) mod client {
    #[cfg(test)]
    pub(crate) use miso_client::Launcher;
    pub(crate) use miso_client::{
        Client, ConnectError, DetachedDaemon, Inbound, Receiving, Seated, Sending,
    };
    pub(crate) mod hello {
        pub(crate) use miso_client::{Standing, Target};
    }
}
pub(crate) use miso_core::command;
pub use miso_core::config;
pub use miso_core::identity;
pub(crate) use miso_core::input_limits;
pub use miso_core::instructions;
pub use miso_core::keymap;
pub mod logging;
pub mod mcp;
pub use miso_core::model_catalog;
pub use miso_core::project;
pub use miso_core::prompt;
pub(crate) mod protocol {
    pub(crate) use miso_client::{
        AttachParams, Catalogs, ChildSnapshot, ClientCall, ClientMessage, MAX_TITLE_CHARS,
        OpenParams, OpenStart, RequestParams, RpcError, SandboxStatus, ServerError, ServerMessage,
        ServerResult, SessionEntry, Snapshot, Unfollowable, Update,
    };
    #[cfg(test)]
    pub(crate) use miso_client::{HelloResult, Opened, SandboxBackend, SessionsParams};
    #[cfg(test)]
    pub(crate) use miso_client::{Incoming, test_build_id};
}
pub mod session_store {
    #[cfg(test)]
    pub(crate) use miso_session::test_origin;
    pub use miso_session::{SessionStore, SessionStoreError};
    pub(crate) mod log {
        pub(crate) use miso_core::session_log::{LogLine, Seq};
    }
}
pub use miso_core::skills;
pub mod startup {
    pub use miso_session::{Startup, StartupError, map_live_session_error, resolve_startup};
}
pub(crate) mod tool;

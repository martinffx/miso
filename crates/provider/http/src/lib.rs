//! The providers reached over HTTP and their credentials: the Responses and Chat Completions
//! clients, `openai`, `openrouter`, configured Provider Profiles, the auth store and OpenAI OAuth.
//! Among Miso crates it depends only on `miso-core`.

mod auth;
mod chat_client;
mod configured;
mod http_errors;
mod openai;
mod openrouter;
mod paced;
mod responses_client;
mod sse;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod test_tools;

pub use auth::openai_oauth::{RefreshTokenResponse, authorize_and_store};
pub use auth::{
    AuthError, AuthRecord, AuthStore, OAuthCredentials, ResolvedAuth, SecretValue, auth_store_path,
    credential_status, load_auth_store, load_auth_store_for, remove_auth_records,
    resolve_credentials_for_provider, resolve_credentials_for_startup,
    resolve_credentials_for_startup_with, store_openai_oauth_record, store_openrouter_api_key,
};
pub use configured::ConfiguredProvider;
pub use openai::OpenAiProvider;
pub use openrouter::OpenRouterProvider;
pub use paced::Paced;
#[cfg(test)]
pub(crate) use test_tools::test_tools;

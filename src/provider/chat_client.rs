//! Chat Completions client. Endpoint-generic: nothing here is specific to one Backend.
//!
//! - [`request`]: builds the outbound `ChatRequest` from a `PromptProjection`.
//! - [`events`]: decodes the `chat.completion.chunk` SSE stream into `ProviderEvent`s.

// T7 wires `build_request` into the client; until then only tests reach it.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod request;

// T7 drives `ChatStreamDecoder` from `ChatClient::stream`; until then only tests reach it.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod events;

#[cfg_attr(not(test), allow(unused_imports))]
pub(crate) use events::ChatStreamDecoder;
#[cfg_attr(not(test), allow(unused_imports))]
pub(crate) use request::build_request;

#[cfg(test)]
mod tests;

//! `find`: a search of a Session's whole log, answered with `Found`. A new `find` on the same
//! connection cancels the one before.

use miso_core::find::Query;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Asks for the matches in the open root's Session `session_id`, its own or a Subagent's. An
/// empty query, and one over `MAX_QUERY_BYTES`, is refused as the line is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindParams {
    pub session_id: Uuid,
    pub query: Query,
}

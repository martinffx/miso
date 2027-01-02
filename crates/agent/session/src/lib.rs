//! The Live Session (the one writer of a Session), the Session Store it saves to, and the startup
//! composition that opens both. Among Miso crates it depends only on `miso-core`.

mod live_session;
mod plan_file;
mod session_store;
mod startup;

pub use live_session::attach::{Attachment, FeedHandle, Lagged, Start};
pub use live_session::child_feeds::{ChildFeeds, ChildSession};
pub use live_session::{
    FlushHandle, HistoryLoad, HistoryRead, LiveSession, LiveSessionError, OpenSubagents,
    SharedReplies, StartupSession, StartupSessionMode, StartupTarget, SuspendedRequest,
    resolve_stored_model,
};
pub use plan_file::{PlanEditError, PlanFile};
pub use session_store::log::{LogError, SAVE_GRACE, read_log, stop_saving};
pub use session_store::{SessionStore, SessionStoreError, StoredSession};
pub use startup::{Startup, StartupError, map_live_session_error, resolve_startup};

#[cfg(any(test, feature = "test-support"))]
pub use live_session::add_turn;
#[cfg(any(test, feature = "test-support"))]
pub use session_store::log::{
    SessionLog, WriterFaults, WriterPause, replay_log, seed_log,
    writer_faults_for_next_opened_log_under,
};
#[cfg(any(test, feature = "test-support"))]
pub use session_store::{seed_record, test_origin};

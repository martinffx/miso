//! Test fixture: a real `LiveSession` over a throwaway store, standing in for the Agent.

use crate::agent::live_session::{LiveSession, SessionView, StartupSessionMode};

pub(crate) struct LiveFixture {
    pub live: LiveSession,
    pub view: SessionView,
    _dir: tempfile::TempDir,
}

impl LiveFixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project =
            crate::project::Project::from_cwd(std::path::Path::new("/tmp/projects/miso")).unwrap();
        let store = crate::session_store::SessionStore::for_test(dir.path().into(), project);
        let (live, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        Self {
            live,
            view,
            _dir: dir,
        }
    }
}

//! Startup composition: the one place a launch becomes a store, a target and a Project Context
//! that agree on the Session's origin.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

use crate::live_session::{
    LiveSession, LiveSessionError, StartupSession, StartupSessionMode, StartupTarget,
};
use crate::session_store::{SessionStore, SessionStoreError};
use miso_core::config::{ModelId, ProviderTable, ToolLimits};
use miso_core::project::{
    ClientEnv, Project, ProjectContext, ProjectError, SessionOrigin, UserPaths,
};

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Session(#[from] LiveSessionError),
}

/// The `io::Error` a Live Session failure reports at startup, by kind.
pub fn map_live_session_error(err: LiveSessionError) -> io::Error {
    match err {
        LiveSessionError::Store(store_err) => map_session_store_error(store_err),
        LiveSessionError::NoStoredSessionForWorkspaceRoot { .. } => {
            io::Error::new(io::ErrorKind::NotFound, err.to_string())
        }
        LiveSessionError::Locked { .. } => {
            io::Error::new(io::ErrorKind::ResourceBusy, err.to_string())
        }
    }
}

fn map_session_store_error(err: SessionStoreError) -> io::Error {
    match err {
        SessionStoreError::Io(err) => err,
        SessionStoreError::NotFound { .. } => io::Error::new(io::ErrorKind::NotFound, err),
        SessionStoreError::Parse(_)
        | SessionStoreError::Validation(_)
        | SessionStoreError::UnsupportedFormat { .. }
        | SessionStoreError::OnlyUnsupportedSessions { .. } => {
            io::Error::new(io::ErrorKind::InvalidData, err)
        }
    }
}

/// What a launch resolved to. The store and the context are built here from one origin.
#[derive(Debug)]
pub struct Startup {
    store: SessionStore,
    target: StartupTarget,
    context: Arc<ProjectContext>,
}

impl Startup {
    /// Consult the stored binding before resolving a default model.
    pub fn runtime(&self) -> Option<&miso_core::types::SessionRuntime> {
        self.target.runtime.as_ref()
    }

    /// The Model ID the Session was last saved with, if any.
    pub fn model(&self) -> Option<&ModelId> {
        self.target.model.as_ref()
    }

    /// The stored Session, when opening it would set its work going.
    pub fn continuing(&self) -> Option<Uuid> {
        match self.target.session {
            StartupSession::Stored {
                id,
                continues: true,
            } => Some(id),
            StartupSession::Stored { .. } | StartupSession::New | StartupSession::Empty(_) => None,
        }
    }

    pub fn context(&self) -> &Arc<ProjectContext> {
        &self.context
    }

    pub fn into_parts(self) -> (SessionStore, StartupTarget, Arc<ProjectContext>) {
        (self.store, self.target, self.context)
    }
}

/// Blocking (runs the Project Context IO); call from `spawn_blocking` on async paths.
/// Resolves `mode` from the launch at `launch_directory` (canonical). The Session's own origin
/// wins over the launch's, then the Project Context may replace a missing Launch Directory; the
/// store and target carry that final origin so it is what gets saved.
pub fn resolve_startup(
    config_root: PathBuf,
    user: &UserPaths,
    env: ClientEnv,
    limits: &ToolLimits,
    providers: &ProviderTable,
    launch_directory: &Path,
    mode: StartupSessionMode,
) -> Result<Startup, StartupError> {
    let launch_origin = SessionOrigin::from_launch(launch_directory)?;
    let launch_workspace_root = launch_origin.workspace_root().to_path_buf();
    let launch_project = Project::from_origin(&launch_origin)?;
    let launch_store =
        SessionStore::from_config_root(config_root.clone(), launch_project, launch_origin);
    let (origin, target) = LiveSession::validate_startup(&launch_store, mode)?;
    let context = ProjectContext::resolve(origin, env, user, limits, providers, launch_directory)?;
    let target_label = match target.session {
        StartupSession::New => "new".to_string(),
        StartupSession::Empty(id) | StartupSession::Stored { id, .. } => id.to_string(),
    };
    tracing::info!(
        session = %target_label,
        launch = %launch_directory.display(),
        workspace_root = %context.origin.workspace_root().display(),
        launch_directory = %context.origin.launch_directory().display(),
        elsewhere = context.origin.workspace_root() != launch_workspace_root.as_path(),
        "resolved startup Session"
    );
    let store = SessionStore::from_config_root(
        config_root,
        context.project.clone(),
        context.origin.clone(),
    );
    Ok(Startup {
        store,
        target,
        context: Arc::new(context),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_session::add_turn;
    use miso_core::project::test_git::{git, repo_with_worktree};
    use std::fs;

    struct Fixture {
        tmp: tempfile::TempDir,
        a: PathBuf,
        b: PathBuf,
    }

    /// A git repo `a` with one commit and a linked worktree `b`.
    fn fixture() -> Fixture {
        let (tmp, a, b) = repo_with_worktree();
        Fixture { tmp, a, b }
    }

    fn start(
        f: &Fixture,
        launch: &Path,
        mode: StartupSessionMode,
    ) -> Result<Startup, StartupError> {
        resolve_startup(
            f.tmp.path().join("state"),
            &UserPaths {
                config_path: f.tmp.path().join("config").join("miso.toml"),
                home: None,
            },
            ClientEnv::from_vars([("SHELL", "/bin/sh")]),
            &ToolLimits::default(),
            &ProviderTable::built_in(),
            launch,
            mode,
        )
    }

    /// Starts the Live Session, makes it save once and returns its Session id.
    async fn create_session(f: &Fixture, launch: &Path) -> Uuid {
        let startup = start(f, launch, StartupSessionMode::New).unwrap();
        let mut live = LiveSession::start(startup.store, startup.target.session).unwrap();
        live.change(|draft| add_turn(draft, "hello"));
        live.flush().await.unwrap();
        live.session().id()
    }

    #[tokio::test]
    async fn startup_distinguishes_new_saved_native_and_bound_acp_before_model_selection() {
        use miso_core::types::SessionRuntime;
        let f = fixture();
        let new = start(&f, &f.a, StartupSessionMode::New).unwrap();
        assert_eq!(new.runtime(), None);
        let mut live = LiveSession::start(new.store, new.target.session).unwrap();
        live.change(|draft| {
            draft
                .apply_decider(|s| {
                    s.bind_acp(
                        miso_core::config::ProviderId::new("cursor").unwrap(),
                        "opaque/one".to_owned().try_into().unwrap(),
                    )
                })
                .unwrap();
            add_turn(draft, "hello");
        });
        let id = live.session().id();
        let expected = live.session().runtime().clone();
        live.close().await.unwrap();
        let resumed = start(&f, &f.a, StartupSessionMode::Resume(id)).unwrap();
        assert_eq!(resumed.runtime(), Some(&expected));
        assert_eq!(resumed.model(), None);
        let native = create_session(&f, &f.a).await;
        let resumed = start(&f, &f.a, StartupSessionMode::Resume(native)).unwrap();
        assert_eq!(resumed.runtime(), Some(&SessionRuntime::Native));
    }

    #[tokio::test]
    async fn resuming_from_another_worktree_keeps_the_sessions_origin() {
        let f = fixture();
        let id = create_session(&f, &f.a).await;

        let startup = start(&f, &f.b, StartupSessionMode::Resume(id)).unwrap();

        assert_eq!(startup.context.origin.workspace_root(), f.a);
        assert_eq!(startup.store.origin(), &startup.context.origin);
    }

    #[tokio::test]
    async fn a_missing_launch_directory_is_replaced_and_the_replacement_is_saved() {
        let f = fixture();
        let nested = f.a.join("nested");
        fs::create_dir(&nested).unwrap();
        let id = create_session(&f, &nested).await;
        fs::remove_dir(&nested).unwrap();

        let startup = start(&f, &f.a, StartupSessionMode::Resume(id)).unwrap();
        assert_eq!(startup.context.origin.launch_directory(), f.a);
        assert_eq!(startup.store.origin(), &startup.context.origin);
        let store = startup.store.clone();
        let mut live = LiveSession::start(startup.store, startup.target.session).unwrap();
        live.change(|draft| add_turn(draft, "again"));
        live.flush().await.unwrap();

        assert_eq!(store.read(id).unwrap().origin.launch_directory(), f.a);
        assert_eq!(store.read(id).unwrap().session.turns().len(), 2);
    }

    #[tokio::test]
    async fn a_missing_workspace_root_fails_naming_the_path() {
        let f = fixture();
        let id = create_session(&f, &f.b).await;
        git(
            &f.a,
            &["worktree", "remove", "--force", f.b.to_str().unwrap()],
        );

        let err = start(&f, &f.a, StartupSessionMode::Resume(id)).unwrap_err();

        assert!(
            matches!(&err, StartupError::Project(ProjectError::MissingWorkspaceRoot(p)) if *p == f.b),
            "{err:?}"
        );
        assert!(err.to_string().contains(&f.b.display().to_string()));
    }

    #[test]
    fn instruction_files_come_from_the_launch_directory() {
        let f = fixture();
        let nested = f.a.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("AGENTS.md"), "nested rules").unwrap();

        let startup = start(&f, &nested, StartupSessionMode::New).unwrap();

        assert!(
            startup
                .context
                .instructions
                .rendered()
                .contains("nested rules")
        );
    }
}

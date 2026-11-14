//! Startup composition: the one place a launch becomes a store, a target and a Project Context
//! that agree on the Session's origin.

use std::path::{Path, PathBuf};

use crate::agent::live_session::{
    LiveSession, LiveSessionError, StartupSessionMode, StartupTarget,
};
use crate::config::ToolLimits;
use crate::project::{ClientEnv, Project, ProjectContext, ProjectError, SessionOrigin, UserPaths};
use crate::session_store::SessionStore;

#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(transparent)]
    Session(#[from] LiveSessionError),
}

/// What a launch resolved to. `target.origin`, `context.origin` and `store`'s origin are equal.
#[derive(Debug)]
pub struct Startup {
    pub store: SessionStore,
    pub target: StartupTarget,
    pub context: ProjectContext,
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
    launch_directory: &Path,
    mode: StartupSessionMode,
) -> Result<Startup, StartupError> {
    let launch_origin = SessionOrigin::from_launch(launch_directory)?;
    let launch_project = Project::from_origin(&launch_origin)?;
    let launch_store =
        SessionStore::from_config_root(config_root.clone(), launch_project, launch_origin);
    let mut target = LiveSession::validate_startup(&launch_store, mode)?;
    let context =
        ProjectContext::resolve(target.origin.clone(), env, user, limits, launch_directory)?;
    target.origin = context.origin.clone();
    let store = SessionStore::from_config_root(
        config_root,
        context.project.clone(),
        context.origin.clone(),
    );
    Ok(Startup {
        store,
        target,
        context,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::UserMessage;
    use crate::project::test_git::git;
    use std::fs;
    use uuid::Uuid;

    struct Fixture {
        tmp: tempfile::TempDir,
        a: PathBuf,
        b: PathBuf,
    }

    /// A git repo `a` with one commit and a linked worktree `b`.
    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let a = base.join("a");
        let b = base.join("b");
        fs::create_dir_all(&a).unwrap();
        git(&a, &["init", "-q"]);
        fs::write(a.join("marker.txt"), "marker").unwrap();
        git(&a, &["add", "."]);
        git(&a, &["commit", "-q", "-m", "init"]);
        git(
            &a,
            &["worktree", "add", "-q", "-b", "other", b.to_str().unwrap()],
        );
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
            launch,
            mode,
        )
    }

    fn add_turn(session: &mut crate::agent::types::Session, text: &str) {
        let id = session
            .create_pending_user_turn(UserMessage::new(text))
            .unwrap();
        session.mark_user_turn_ready(id).unwrap();
        let selected = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&selected).unwrap();
    }

    /// Starts the Live Session, makes it save once and returns its Session id.
    async fn create_session(f: &Fixture, launch: &Path) -> Uuid {
        let startup = start(f, launch, StartupSessionMode::New).unwrap();
        let (mut live, _view) = LiveSession::start(startup.store, startup.target).unwrap();
        live.update(|session| add_turn(session, "hello"));
        live.flush().await;
        live.session().id()
    }

    #[tokio::test]
    async fn resuming_from_another_worktree_keeps_the_sessions_origin() {
        let f = fixture();
        let id = create_session(&f, &f.a).await;

        let startup = start(&f, &f.b, StartupSessionMode::Resume(id)).unwrap();

        assert_eq!(startup.context.origin.workspace_root(), f.a);
        assert_eq!(startup.target.origin, startup.context.origin);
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
        let store = startup.store.clone();
        let (mut live, _view) = LiveSession::start(startup.store, startup.target).unwrap();
        // Starting is not a change; the origin is stamped by the next save.
        live.update(|session| add_turn(session, "again"));
        live.flush().await;

        assert_eq!(store.read(id).unwrap().origin.launch_directory(), f.a);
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

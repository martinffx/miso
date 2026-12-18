use super::{ClientEnv, Project, ProjectError, SessionOrigin};
use crate::agent::definitions::AgentCatalog;
use crate::config::{ProviderTable, ToolLimits};
use crate::instructions::{InstructionSet, load_instruction_set};
use crate::skills::SkillCatalog;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The per-user locations a Project Context reads global state from.
#[derive(Debug, Clone)]
pub struct UserPaths {
    pub config_path: PathBuf,
    pub home: Option<PathBuf>,
}

/// Everything discovered for a Session from its origin and Client Environment.
#[derive(Debug, Clone)]
pub struct ProjectContext {
    /// The origin the context was resolved from; records a Launch Directory replacement.
    pub origin: SessionOrigin,
    pub project: Project,
    pub env: ClientEnv,
    pub instructions: InstructionSet,
    pub skills: Arc<SkillCatalog>,
    pub agents: Arc<AgentCatalog>,
}

impl ProjectContext {
    /// The only IO, and it is blocking (git subprocesses and filesystem walks; call it from
    /// `spawn_blocking` on async paths). A missing Workspace Root is an error; a missing Launch Directory
    /// is replaced by `current_dir` when that has the same Workspace Root, else by the Workspace Root.
    pub fn resolve(
        origin: SessionOrigin,
        env: ClientEnv,
        user: &UserPaths,
        limits: &ToolLimits,
        providers: &ProviderTable,
        current_dir: &Path,
    ) -> Result<Self, ProjectError> {
        if !dir_exists(origin.workspace_root())? {
            return Err(ProjectError::MissingWorkspaceRoot(
                origin.workspace_root().to_path_buf(),
            ));
        }
        let origin = if dir_exists(origin.launch_directory())? {
            origin
        } else {
            let same_root = current_dir.canonicalize().ok().filter(|current| {
                SessionOrigin::from_launch(current)
                    .is_ok_and(|here| here.workspace_root == origin.workspace_root())
            });
            let launch_directory =
                same_root.unwrap_or_else(|| origin.workspace_root().to_path_buf());
            tracing::warn!(
                missing = %origin.launch_directory().display(),
                replacement = %launch_directory.display(),
                "stored Launch Directory is missing; using a replacement"
            );
            origin.with_launch_directory(launch_directory)?
        };
        let project = Project::from_origin(&origin)?;
        let git_root = project.repo_root();
        let (instructions, instruction_warnings) =
            load_instruction_set(&user.config_path, origin.launch_directory(), git_root);
        let skills = Arc::new(SkillCatalog::discover(
            user.home.as_deref(),
            origin.launch_directory(),
            git_root,
            limits,
        ));
        let agents = Arc::new(AgentCatalog::load(
            &user.config_path,
            origin.workspace_root(),
            providers,
        ));
        for warning in &instruction_warnings {
            tracing::warn!(
                instruction_file = %warning.path_label,
                warning = %warning.message,
                "skipped instruction file"
            );
        }
        for diagnostic in agents.diagnostics() {
            tracing::warn!(agent_file = %diagnostic.path.display(), warning = %diagnostic.message,
                "skipped agent definition");
        }
        for diagnostic in skills.diagnostics() {
            tracing::warn!(path = %diagnostic.path.display(), message = %diagnostic.message, "skill discovery failed");
        }
        Ok(Self {
            origin,
            project,
            env,
            instructions,
            skills,
            agents,
        })
    }
}

/// Whether `path` is an existing directory; a missing or non-directory path is `false`, any other
/// IO error (for example permission denied) propagates so the real cause shows.
fn dir_exists(path: &Path) -> Result<bool, ProjectError> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture {
        _tmp: tempfile::TempDir,
        repo: PathBuf,
        nested: PathBuf,
        user: UserPaths,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let nested = repo.join("a/b");
        fs::create_dir_all(&nested).unwrap();
        let config = tmp.path().join("config");
        fs::create_dir_all(&config).unwrap();
        crate::project::test_git::git(&repo, &["init", "-q"]);
        let user = UserPaths {
            config_path: config.join("miso.toml"),
            home: Some(tmp.path().join("home")),
        };
        Fixture {
            _tmp: tmp,
            repo,
            nested,
            user,
        }
    }

    fn resolve(
        f: &Fixture,
        origin: SessionOrigin,
        cwd: &Path,
    ) -> Result<ProjectContext, ProjectError> {
        ProjectContext::resolve(
            origin,
            ClientEnv::from_vars([("SHELL", "/bin/zsh")]),
            &f.user,
            &ToolLimits::default(),
            &ProviderTable::built_in(),
            cwd,
        )
    }

    #[test]
    fn instruction_files_and_skills_are_discovered_from_a_nested_launch_directory() {
        let f = fixture();
        fs::write(f.repo.join("AGENTS.md"), "root rules").unwrap();
        fs::write(f.nested.join("AGENTS.md"), "nested rules").unwrap();
        let skill = f.nested.join(".agents/skills/demo");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: a demo\n---\nbody\n",
        )
        .unwrap();
        let origin = SessionOrigin::from_launch(&f.nested).unwrap();

        let ctx = resolve(&f, origin, &f.repo).unwrap();

        let rendered = ctx.instructions.rendered();
        assert!(rendered.contains("root rules") && rendered.contains("nested rules"));
        assert!(ctx.skills.skills().any(|s| s.metadata().name == "demo"));
    }

    #[test]
    fn agent_catalog_reads_the_workspace_roots_agents() {
        let f = fixture();
        let agents = f.repo.join(".miso/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("helper.md"),
            "---\nname: helper\ndescription: helps\n---\nprompt\n",
        )
        .unwrap();
        let origin = SessionOrigin::from_launch(&f.nested).unwrap();

        let ctx = resolve(&f, origin, &f.repo).unwrap();

        assert!(ctx.agents.get("helper").is_some());
    }

    #[test]
    fn a_missing_workspace_root_is_a_typed_error_naming_the_path() {
        let f = fixture();
        let gone = f.repo.join("gone");
        let origin = SessionOrigin::new(gone.clone(), gone.clone()).unwrap();

        let err = resolve(&f, origin, &f.repo).unwrap_err();

        assert!(matches!(&err, ProjectError::MissingWorkspaceRoot(p) if *p == gone));
        assert!(err.to_string().contains(gone.to_str().unwrap()));
    }

    #[test]
    fn a_workspace_root_that_is_a_regular_file_is_missing() {
        let f = fixture();
        let file = f.repo.join("file");
        fs::write(&file, "x").unwrap();
        let origin = SessionOrigin::new(file.clone(), file.clone()).unwrap();

        let err = resolve(&f, origin, &f.repo).unwrap_err();

        assert!(matches!(&err, ProjectError::MissingWorkspaceRoot(p) if *p == file));
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_workspace_root_parent_is_an_io_error_not_missing() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let f = fixture();
        let locked = f.repo.join("locked");
        let root = locked.join("root");
        fs::create_dir_all(&root).unwrap();
        let origin = SessionOrigin::new(root.clone(), root).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let result = resolve(&f, origin, &f.repo);

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(result, Err(ProjectError::Io(_))), "{result:?}");
    }

    #[test]
    fn a_missing_launch_directory_falls_back_to_a_current_directory_inside_the_root() {
        let f = fixture();
        let origin = SessionOrigin::from_launch(&f.repo).unwrap();
        let origin = origin
            .clone()
            .with_launch_directory(origin.workspace_root().join("removed"))
            .unwrap();

        let ctx = resolve(&f, origin.clone(), &f.nested).unwrap();

        assert_eq!(ctx.origin.workspace_root(), origin.workspace_root());
        assert_eq!(
            ctx.origin.launch_directory(),
            f.nested.canonicalize().unwrap()
        );
    }

    #[test]
    fn a_missing_launch_directory_falls_back_to_the_root_when_the_current_directory_is_outside() {
        let f = fixture();
        let other = tempfile::tempdir().unwrap();
        let origin = SessionOrigin::from_launch(&f.repo).unwrap();
        let origin = origin
            .clone()
            .with_launch_directory(origin.workspace_root().join("removed"))
            .unwrap();

        let ctx = resolve(&f, origin.clone(), other.path()).unwrap();

        assert_eq!(ctx.origin.launch_directory(), origin.workspace_root());
    }

    #[test]
    fn a_missing_launch_directory_falls_back_to_the_root_when_the_current_directory_is_missing() {
        let f = fixture();
        let origin = SessionOrigin::from_launch(&f.repo).unwrap();
        let origin = origin
            .clone()
            .with_launch_directory(origin.workspace_root().join("removed"))
            .unwrap();

        let ctx = resolve(&f, origin.clone(), &f.repo.join("also-removed")).unwrap();

        assert_eq!(ctx.origin.launch_directory(), origin.workspace_root());
    }

    #[test]
    fn a_missing_launch_directory_ignores_a_current_directory_in_a_nested_worktree() {
        let f = fixture();
        crate::project::test_git::git(&f.repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let wt = f.repo.join(".worktrees/b");
        crate::project::test_git::git(
            &f.repo,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "wt"],
        );
        let inside = wt.join("src");
        fs::create_dir_all(&inside).unwrap();
        let origin = SessionOrigin::from_launch(&f.repo).unwrap();
        let origin = origin
            .clone()
            .with_launch_directory(origin.workspace_root().join("removed"))
            .unwrap();

        let ctx = resolve(&f, origin.clone(), &inside).unwrap();

        assert_eq!(ctx.origin.launch_directory(), origin.workspace_root());
    }

    #[test]
    fn shell_and_env_come_from_the_given_client_env() {
        let f = fixture();
        let origin = SessionOrigin::from_launch(&f.repo).unwrap();

        let ctx = resolve(&f, origin, &f.repo).unwrap();

        assert_eq!(ctx.env.shell(), PathBuf::from("/bin/zsh"));
        assert_eq!(ctx.env.get("SHELL").unwrap(), "/bin/zsh");
    }
}

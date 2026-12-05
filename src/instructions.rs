use crate::project::ClientEnv;
use crate::prompt::canonicalize_prompt_body;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InstructionScope {
    Global,
    RepositoryRoot,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFile {
    scope: InstructionScope,
    path_label: String,
    body: String,
}

impl InstructionFile {
    pub fn new(scope: InstructionScope, path_label: impl Into<String>, body: &str) -> Self {
        Self {
            scope,
            path_label: path_label.into(),
            body: canonicalize_prompt_body(body),
        }
    }

    pub fn scope(&self) -> InstructionScope {
        self.scope
    }

    #[cfg(test)]
    pub fn path_label(&self) -> &str {
        &self.path_label
    }

    #[cfg(test)]
    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn rendered(&self) -> String {
        format!(
            "## Instruction File: {} - {}\n\n{}## End Instruction File: {} - {}\n",
            self.scope.label(),
            self.path_label,
            self.body,
            self.scope.label(),
            self.path_label
        )
    }
}

impl InstructionScope {
    pub fn label(self) -> &'static str {
        match self {
            InstructionScope::Global => "global",
            InstructionScope::RepositoryRoot => "repository root",
            InstructionScope::Local => "local",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionSet {
    files: Vec<InstructionFile>,
    rendered: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionDiscovery {
    pub instructions: InstructionSet,
    pub warnings: Vec<InstructionDiscoveryWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionDiscoveryWarning {
    pub path_label: String,
    pub message: String,
}

struct DiscoveredInstructionFile {
    canonical_path: PathBuf,
    file: InstructionFile,
}

struct DiscoveredInstructionFiles {
    files: Vec<DiscoveredInstructionFile>,
    warnings: Vec<InstructionDiscoveryWarning>,
}

impl InstructionSet {
    pub fn new(files: Vec<InstructionFile>) -> Self {
        let mut files = files;
        files.sort_by_key(InstructionFile::scope);
        let rendered = files
            .iter()
            .map(InstructionFile::rendered)
            .collect::<Vec<_>>()
            .join("\n");
        Self { files, rendered }
    }

    pub fn files(&self) -> &[InstructionFile] {
        &self.files
    }

    pub fn rendered(&self) -> &str {
        &self.rendered
    }
}

pub const INSTRUCTION_FILENAMES: &[&str] = &["AGENTS.md"];

pub fn discover_global_instruction_files(config_path: &Path) -> InstructionDiscovery {
    let config_root = config_path.parent().unwrap_or_else(|| Path::new("."));
    discover_instruction_files_in_scope(config_root, config_root, InstructionScope::Global)
}

/// A relative `cwd` is read against the Client Environment's `PWD`, not the daemon's own
/// directory; the Launch Directory a Session passes is already absolute.
pub fn discover_project_instruction_files(
    cwd: &Path,
    repo_root: Option<&Path>,
    env: &ClientEnv,
) -> InstructionDiscovery {
    let startup_cwd = absolute_startup_path(cwd, env);
    if let Err(err) = startup_cwd.canonicalize() {
        return InstructionDiscovery {
            instructions: InstructionSet::default(),
            warnings: vec![InstructionDiscoveryWarning {
                path_label: startup_cwd.display().to_string(),
                message: format!("failed to resolve current working directory: {err}"),
            }],
        };
    }

    let repo_root = match repo_root {
        Some(repo_root) => match repo_root.canonicalize() {
            Ok(repo_root) => Some(repo_root),
            Err(err) => {
                return InstructionDiscovery {
                    instructions: InstructionSet::default(),
                    warnings: vec![InstructionDiscoveryWarning {
                        path_label: repo_root.display().to_string(),
                        message: format!("failed to resolve git root: {err}"),
                    }],
                };
            }
        },
        None => None,
    };

    let mut warnings = Vec::new();
    let nearest_dir = nearest_instruction_dir(&startup_cwd);

    let mut files = Vec::new();
    let mut seen_paths = BTreeSet::new();
    if let Some(repo_root) = repo_root.as_deref() {
        let discovery = discover_instruction_files_at_dir_with_paths(
            repo_root,
            repo_root,
            repo_root,
            InstructionScope::RepositoryRoot,
            "instruction root",
        );
        append_unique_files(&mut files, &mut seen_paths, discovery.files);
        warnings.extend(discovery.warnings);
    }

    if let Some(nearest_dir) = nearest_dir.as_deref()
        && Some(nearest_dir) != repo_root.as_deref()
    {
        let discovery = discover_instruction_files_at_dir_with_paths(
            nearest_dir,
            nearest_dir,
            nearest_dir,
            InstructionScope::Local,
            "instruction root",
        );
        append_unique_files(&mut files, &mut seen_paths, discovery.files);
        warnings.extend(discovery.warnings);
    }

    InstructionDiscovery {
        instructions: InstructionSet::new(files),
        warnings,
    }
}

fn discover_instruction_files_in_scope(
    root: &Path,
    boundary_root: &Path,
    scope: InstructionScope,
) -> InstructionDiscovery {
    discover_instruction_files_at_dir(root, root, boundary_root, scope, "config root")
}

fn discover_instruction_files_at_dir(
    label_root: &Path,
    root: &Path,
    boundary_root: &Path,
    scope: InstructionScope,
    boundary_label: &str,
) -> InstructionDiscovery {
    let discovered = discover_instruction_files_at_dir_with_paths(
        label_root,
        root,
        boundary_root,
        scope,
        boundary_label,
    );
    InstructionDiscovery {
        instructions: InstructionSet::new(
            discovered
                .files
                .into_iter()
                .map(|discovered| discovered.file)
                .collect(),
        ),
        warnings: discovered.warnings,
    }
}

fn discover_instruction_files_at_dir_with_paths(
    label_root: &Path,
    root: &Path,
    boundary_root: &Path,
    scope: InstructionScope,
    boundary_label: &str,
) -> DiscoveredInstructionFiles {
    let mut files = Vec::new();
    let mut warnings = Vec::new();

    for filename in INSTRUCTION_FILENAMES {
        let path = root.join(filename);
        let path_label = label_path(label_root, &path);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                warnings.push(InstructionDiscoveryWarning {
                    path_label,
                    message: format!("failed to inspect instruction file: {err}"),
                });
                continue;
            }
        };

        let read_path = if metadata.file_type().is_symlink() {
            match canonical_path_within_boundary(&path, boundary_root, boundary_label) {
                Ok(canonical_path) => canonical_path,
                Err(message) => {
                    warnings.push(InstructionDiscoveryWarning {
                        path_label,
                        message,
                    });
                    continue;
                }
            }
        } else {
            match path.canonicalize() {
                Ok(canonical_path) => canonical_path,
                Err(err) => {
                    warnings.push(InstructionDiscoveryWarning {
                        path_label,
                        message: format!("failed to resolve instruction file: {err}"),
                    });
                    continue;
                }
            }
        };

        match std::fs::read_to_string(&read_path) {
            Ok(body) => files.push(DiscoveredInstructionFile {
                canonical_path: read_path,
                file: InstructionFile::new(scope, path_label, &body),
            }),
            Err(err) => warnings.push(InstructionDiscoveryWarning {
                path_label,
                message: format!("failed to read instruction file: {err}"),
            }),
        }
    }

    DiscoveredInstructionFiles { files, warnings }
}

fn canonical_path_within_boundary(
    path: &Path,
    boundary_root: &Path,
    boundary_label: &str,
) -> Result<PathBuf, String> {
    let canonical_root = boundary_root
        .canonicalize()
        .map_err(|err| format!("failed to resolve instruction root: {err}"))?;
    let canonical_path = path
        .canonicalize()
        .map_err(|err| format!("failed to resolve instruction file: {err}"))?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err(format!(
            "instruction file symlink points outside {boundary_label}"
        ));
    }
    Ok(canonical_path)
}

fn label_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn nearest_instruction_dir(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|ancestor| {
            INSTRUCTION_FILENAMES
                .iter()
                .any(|filename| ancestor.join(filename).exists())
        })
        .map(Path::to_path_buf)
}

/// `path` made absolute against the Client's `PWD` when it names one, else the process's own
/// current directory (the in-process Client is the process).
fn absolute_startup_path(path: &Path, env: &ClientEnv) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let client_dir = env
        .get("PWD")
        .map(PathBuf::from)
        .filter(|pwd| pwd.is_absolute());
    client_dir
        .or_else(|| std::env::current_dir().ok())
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|| path.to_path_buf())
}

fn append_unique_files(
    files: &mut Vec<InstructionFile>,
    seen_paths: &mut BTreeSet<PathBuf>,
    discovered_files: Vec<DiscoveredInstructionFile>,
) {
    for discovered in discovered_files {
        if seen_paths.insert(discovered.canonical_path) {
            files.push(discovered.file);
        }
    }
}

/// Global instruction files followed by project ones, with a warning for each skipped file.
pub fn load_instruction_set(
    config_path: &Path,
    launch_directory: &Path,
    git_root: Option<&Path>,
    env: &ClientEnv,
) -> (InstructionSet, Vec<InstructionDiscoveryWarning>) {
    let global = discover_global_instruction_files(config_path);
    let project = discover_project_instruction_files(launch_directory, git_root, env);

    let warnings = global
        .warnings
        .iter()
        .chain(project.warnings.iter())
        .cloned()
        .collect();
    let files = global
        .instructions
        .files()
        .iter()
        .chain(project.instructions.files().iter())
        .cloned()
        .collect();
    (InstructionSet::new(files), warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_instruction_bodies() {
        let file =
            InstructionFile::new(InstructionScope::Global, "AGENTS.md", "one\r\ntwo\r\n  \n");

        assert_eq!(file.body(), "one\ntwo\n");
        assert_eq!(
            file.rendered(),
            "## Instruction File: global - AGENTS.md\n\none\ntwo\n## End Instruction File: global - AGENTS.md\n"
        );
    }

    #[test]
    fn renders_deterministic_delimiters_with_scope_and_path_labels() {
        let set = InstructionSet::new(vec![
            InstructionFile::new(InstructionScope::Local, "src/AGENTS.md", "local"),
            InstructionFile::new(InstructionScope::RepositoryRoot, "AGENTS.md", "repo"),
            InstructionFile::new(InstructionScope::Global, "AGENTS.md", "global"),
        ]);

        assert_eq!(
            set.rendered(),
            concat!(
                "## Instruction File: global - AGENTS.md\n\n",
                "global\n",
                "## End Instruction File: global - AGENTS.md\n\n",
                "## Instruction File: repository root - AGENTS.md\n\n",
                "repo\n",
                "## End Instruction File: repository root - AGENTS.md\n\n",
                "## Instruction File: local - src/AGENTS.md\n\n",
                "local\n",
                "## End Instruction File: local - src/AGENTS.md\n"
            )
        );
    }

    #[test]
    fn global_discovery_returns_empty_when_no_instruction_files_exist() {
        let tempdir = tempfile::tempdir().unwrap();
        let discovery = discover_global_instruction_files(&tempdir.path().join("miso.toml"));

        assert!(discovery.instructions.files().is_empty());
        assert!(discovery.warnings.is_empty());
    }

    #[test]
    fn global_discovery_loads_one_instruction_file() {
        let tempdir = tempfile::tempdir().unwrap();
        std::fs::write(tempdir.path().join("AGENTS.md"), "global agents").unwrap();

        let discovery = discover_global_instruction_files(&tempdir.path().join("miso.toml"));

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(
            discovery.instructions.files()[0].scope(),
            InstructionScope::Global
        );
        assert_eq!(discovery.instructions.files()[0].path_label(), "AGENTS.md");
        assert_eq!(discovery.instructions.files()[0].body(), "global agents\n");
        assert!(discovery.warnings.is_empty());
    }

    #[test]
    fn global_discovery_ignores_claude_instruction_files() {
        let tempdir = tempfile::tempdir().unwrap();
        std::fs::write(tempdir.path().join("AGENTS.md"), "agents").unwrap();
        std::fs::write(tempdir.path().join("CLAUDE.md"), "claude").unwrap();

        let discovery = discover_global_instruction_files(&tempdir.path().join("miso.toml"));

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(discovery.instructions.files()[0].path_label(), "AGENTS.md");
        assert_eq!(discovery.instructions.files()[0].body(), "agents\n");
        assert!(discovery.warnings.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn global_discovery_skips_symlink_escapes_outside_config_root() {
        let tempdir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("AGENTS.md"), "outside").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("AGENTS.md"),
            tempdir.path().join("AGENTS.md"),
        )
        .unwrap();

        let discovery = discover_global_instruction_files(&tempdir.path().join("miso.toml"));

        assert!(discovery.instructions.files().is_empty());
        assert_eq!(discovery.warnings.len(), 1);
        assert!(
            discovery.warnings[0]
                .message
                .contains("outside config root")
        );
    }

    #[test]
    fn project_discovery_finds_cwd_local_instruction_files_outside_git() {
        let tempdir = tempfile::tempdir().unwrap();
        let nested = tempdir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(tempdir.path().join("AGENTS.md"), "local").unwrap();

        let discovery = discover_project_instruction_files(&nested, None, &ClientEnv::default());

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(
            discovery.instructions.files()[0].scope(),
            InstructionScope::Local
        );
        assert_eq!(discovery.instructions.files()[0].body(), "local\n");
    }

    #[test]
    fn project_discovery_finds_git_root_instruction_files() {
        let tempdir = tempfile::tempdir().unwrap();
        init_git_repo(tempdir.path());
        let nested = tempdir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(tempdir.path().join("AGENTS.md"), "repo").unwrap();

        let discovery = discover_project_instruction_files(
            &nested,
            Some(tempdir.path()),
            &ClientEnv::default(),
        );

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(
            discovery.instructions.files()[0].scope(),
            InstructionScope::RepositoryRoot
        );
        assert_eq!(discovery.instructions.files()[0].body(), "repo\n");
    }

    #[test]
    fn project_discovery_labels_local_files_outside_git_relative_to_local_scope() {
        let tempdir = tempfile::tempdir().unwrap();
        let repo = tempdir.path().join("repo");
        let nested = repo.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        init_git_repo(&repo);
        std::fs::write(tempdir.path().join("AGENTS.md"), "local").unwrap();

        let discovery =
            discover_project_instruction_files(&nested, Some(&repo), &ClientEnv::default());

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(
            discovery.instructions.files()[0].scope(),
            InstructionScope::Local
        );
        assert_eq!(discovery.instructions.files()[0].path_label(), "AGENTS.md");
        assert_eq!(discovery.instructions.files()[0].body(), "local\n");
    }

    #[test]
    fn project_discovery_finds_deeper_nearest_ancestor_in_addition_to_git_root() {
        let tempdir = tempfile::tempdir().unwrap();
        init_git_repo(tempdir.path());
        let src = tempdir.path().join("src");
        let nested = src.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(tempdir.path().join("AGENTS.md"), "repo").unwrap();
        std::fs::write(src.join("AGENTS.md"), "local").unwrap();

        let discovery = discover_project_instruction_files(
            &nested,
            Some(tempdir.path()),
            &ClientEnv::default(),
        );
        let scopes: Vec<InstructionScope> = discovery
            .instructions
            .files()
            .iter()
            .map(InstructionFile::scope)
            .collect();

        assert_eq!(
            scopes,
            vec![InstructionScope::RepositoryRoot, InstructionScope::Local]
        );
    }

    #[test]
    fn project_discovery_deduplicates_when_nearest_ancestor_is_git_root() {
        let tempdir = tempfile::tempdir().unwrap();
        init_git_repo(tempdir.path());
        std::fs::write(tempdir.path().join("AGENTS.md"), "repo").unwrap();

        let discovery = discover_project_instruction_files(
            tempdir.path(),
            Some(tempdir.path()),
            &ClientEnv::default(),
        );

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(
            discovery.instructions.files()[0].scope(),
            InstructionScope::RepositoryRoot
        );
    }

    #[cfg(unix)]
    #[test]
    fn project_discovery_uses_startup_path_ancestry_for_local_files() {
        let tempdir = tempfile::tempdir().unwrap();
        let work = tempdir.path().join("work");
        let actual = tempdir.path().join("actual");
        let nested = actual.join("nested");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(work.join("AGENTS.md"), "startup-path").unwrap();
        std::os::unix::fs::symlink(&actual, work.join("link")).unwrap();

        let discovery = discover_project_instruction_files(
            &work.join("link").join("nested"),
            None,
            &ClientEnv::default(),
        );

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(discovery.instructions.files()[0].body(), "startup-path\n");
    }

    #[cfg(unix)]
    #[test]
    fn project_discovery_deduplicates_canonical_instruction_paths() {
        let tempdir = tempfile::tempdir().unwrap();
        init_git_repo(tempdir.path());
        let src = tempdir.path().join("src");
        let nested = src.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(src.join("AGENTS.md"), "shared").unwrap();
        std::os::unix::fs::symlink(src.join("AGENTS.md"), tempdir.path().join("AGENTS.md"))
            .unwrap();

        let discovery = discover_project_instruction_files(
            &nested,
            Some(tempdir.path()),
            &ClientEnv::default(),
        );

        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(
            discovery.instructions.files()[0].scope(),
            InstructionScope::RepositoryRoot
        );
        assert_eq!(discovery.instructions.files()[0].body(), "shared\n");
    }

    #[test]
    fn a_relative_directory_is_read_against_the_clients_pwd() {
        let client_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(client_dir.path().join("nested")).unwrap();
        std::fs::write(client_dir.path().join("nested/AGENTS.md"), "client rules").unwrap();
        let env = ClientEnv::from_vars([("PWD", client_dir.path())]);

        let discovery = discover_project_instruction_files(Path::new("nested"), None, &env);

        assert!(discovery.warnings.is_empty(), "{:?}", discovery.warnings);
        assert_eq!(discovery.instructions.files().len(), 1);
        assert_eq!(discovery.instructions.files()[0].body(), "client rules\n");
    }

    fn init_git_repo(path: &Path) {
        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(output.status.success());
    }
}

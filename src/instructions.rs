use crate::prompt::canonicalize_prompt_body;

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

    pub fn path_label(&self) -> &str {
        &self.path_label
    }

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

impl InstructionSet {
    pub fn new(files: Vec<InstructionFile>) -> Self {
        let mut files = files;
        files.sort_by(|left, right| {
            left.scope
                .cmp(&right.scope)
                .then_with(|| filename_rank(&left.path_label).cmp(&filename_rank(&right.path_label)))
                .then_with(|| left.path_label.cmp(&right.path_label))
        });
        Self { files }
    }

    pub fn files(&self) -> &[InstructionFile] {
        &self.files
    }

    pub fn rendered(&self) -> String {
        self.files
            .iter()
            .map(InstructionFile::rendered)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub const INSTRUCTION_FILENAMES: &[&str] = &["AGENTS.md", "CLAUDE.md"];

pub fn discover_global_instruction_files(config_path: &Path) -> InstructionDiscovery {
    let config_root = config_path.parent().unwrap_or_else(|| Path::new("."));
    discover_instruction_files_in_scope(config_root, config_root, InstructionScope::Global)
}

pub(crate) fn filename_rank(path: &str) -> usize {
    let filename = Path::new(path)
        .file_name()
        .and_then(|filename| filename.to_str())
        .unwrap_or(path);
    INSTRUCTION_FILENAMES
        .iter()
        .position(|known_filename| *known_filename == filename)
        .unwrap_or(INSTRUCTION_FILENAMES.len())
}

fn discover_instruction_files_in_scope(
    root: &Path,
    boundary_root: &Path,
    scope: InstructionScope,
) -> InstructionDiscovery {
    let mut files = Vec::new();
    let mut warnings = Vec::new();

    for filename in INSTRUCTION_FILENAMES {
        let path = root.join(filename);
        let path_label = label_path(root, &path);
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
            match canonical_path_within_boundary(&path, boundary_root) {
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
            path.clone()
        };

        match std::fs::read_to_string(&read_path) {
            Ok(body) => files.push(InstructionFile::new(scope, path_label, &body)),
            Err(err) => warnings.push(InstructionDiscoveryWarning {
                path_label,
                message: format!("failed to read instruction file: {err}"),
            }),
        }
    }

    InstructionDiscovery {
        instructions: InstructionSet::new(files),
        warnings,
    }
}

fn canonical_path_within_boundary(path: &Path, boundary_root: &Path) -> Result<PathBuf, String> {
    let canonical_root = boundary_root
        .canonicalize()
        .map_err(|err| format!("failed to resolve instruction root: {err}"))?;
    let canonical_path = path
        .canonicalize()
        .map_err(|err| format!("failed to resolve instruction file: {err}"))?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err("instruction file symlink points outside config root".to_string());
    }
    Ok(canonical_path)
}

fn label_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_instruction_bodies() {
        let file = InstructionFile::new(InstructionScope::Global, "AGENTS.md", "one\r\ntwo\r\n  \n");

        assert_eq!(file.body(), "one\ntwo\n");
        assert_eq!(
            file.rendered(),
            "## Instruction File: global - AGENTS.md\n\none\ntwo\n## End Instruction File: global - AGENTS.md\n"
        );
    }

    #[test]
    fn orders_agents_before_claude_within_one_scope() {
        let set = InstructionSet::new(vec![
            InstructionFile::new(InstructionScope::Global, "CLAUDE.md", "claude"),
            InstructionFile::new(InstructionScope::Global, "AGENTS.md", "agents"),
        ]);

        let labels: Vec<&str> = set.files().iter().map(InstructionFile::path_label).collect();
        assert_eq!(labels, vec!["AGENTS.md", "CLAUDE.md"]);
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
        assert_eq!(discovery.instructions.files()[0].scope(), InstructionScope::Global);
        assert_eq!(discovery.instructions.files()[0].path_label(), "AGENTS.md");
        assert_eq!(discovery.instructions.files()[0].body(), "global agents\n");
        assert!(discovery.warnings.is_empty());
    }

    #[test]
    fn global_discovery_loads_both_instruction_files_in_deterministic_order() {
        let tempdir = tempfile::tempdir().unwrap();
        std::fs::write(tempdir.path().join("CLAUDE.md"), "claude").unwrap();
        std::fs::write(tempdir.path().join("AGENTS.md"), "agents").unwrap();

        let discovery = discover_global_instruction_files(&tempdir.path().join("miso.toml"));
        let labels: Vec<&str> = discovery
            .instructions
            .files()
            .iter()
            .map(InstructionFile::path_label)
            .collect();

        assert_eq!(labels, vec!["AGENTS.md", "CLAUDE.md"]);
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
        assert!(discovery.warnings[0].message.contains("outside config root"));
    }
}
